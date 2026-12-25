#!/usr/bin/env python3
"""Check on the host what Cargo, rustc, cc and the linker do with our flags.

Usage: run.py SITE.json WORK_DIRECTORY RESULTS.json [CASE_PREFIX ...]

SITE.json (see README.md) names the toolchain, compilers and SDKs. Nothing is
run on AROS. WORK_DIRECTORY is made and reused; delete it afterwards.
"""
import hashlib, json, os, re, shutil, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
H = Path(__file__).resolve().parent; HOME = Path.home(); WS = H / 'ws'; RA = H.parents[2]
sys.path.insert(0, str(RA / 'tools'))
from cargo_flags import (PROFILES, SEP, Refused, c_tools, check_environment, compose, foreign_sources as foreign,
                         link_state, link_verdict, options, require_link, target_spec)
if len(sys.argv) < 4: sys.exit(__doc__)
CONF = json.loads(Path(sys.argv[1]).read_text()); W = Path(sys.argv[2]).resolve(); only = sys.argv[4:]
TC = Path(subprocess.check_output(['rustup', 'run', CONF['toolchain'], 'rustc', '--print', 'sysroot'], text=True).strip()); CARGO = str(TC / 'bin/cargo'); SRC = TC / 'lib/rustlib/src/rust'
SITE = {k: {n: Path(v) for n, v in t.items()} for k, t in CONF['targets'].items()}
NM = str(SITE['v1']['nm'])
P = {'A': PROFILES['dos'], 'B': PROFILES['unix']}
CHECK = ['--check-cfg', 'cfg(aros_paths, values("unix", "dos"))']
PROF = {k: p.rustflags for k, p in P.items()}
BASE = {'v1': json.loads((RA / 'profiles/x86_64-v1-pc.json').read_text()), 'pi': json.loads((RA / 'profiles/aarch64-v1-raspi-unix.json').read_text()),
        'v11': json.loads((RA / 'x86_64-aros.json.in').read_text().replace('@AROS_EXTRA_LIBS@', '').replace('@AROS_GCC@', 'x').replace('@AROS_SDK@', 'x'))}
NONIX = {**BASE['v1'], 'pre-link-args': {'gnu-cc': []}}
STEM = {'v1': 'x86_64-v1-pc', 'pi': 'aarch64-v1-raspi-unix', 'v11': 'x86_64-aros'}
STD = W / 'std-guarded/library'
CARGO_HOME = Path(os.environ.get('CARGO_HOME', HOME / '.cargo'))


def spec(d, site, prof, stem=None, nix=None):
    """Write a target JSON the way the composer would: the profile owns -nix."""
    t = SITE[site]; b = json.loads(json.dumps(BASE[site])); nix = prof == 'B' if nix is None else nix
    b['pre-link-args'] = {'gnu-cc': ['-nix'] if nix else []}
    p = d / ((stem or STEM[site] + ('-dos' if prof == 'A' else '')) + '.json')
    p.write_text(json.dumps(target_spec(b, PROFILES['unix' if nix else 'dos'], H / 'cc-log.py', [f'--sysroot={t["sdk"]}'], ['-lpthread'])))
    return p


def env_for(d, site, stem, extra=None):
    t = SITE[site]; common = f'--sysroot={t["sdk"]} -fno-pic' + ('' if site == 'pi' else ' -mcmodel=large')
    for n in ('log', 'cc'): (d / n).mkdir(exist_ok=True)
    e = {'PATH': '/usr/bin:/bin', 'HOME': str(HOME), 'CARGO_HOME': str(CARGO_HOME), 'RUSTC': str(TC / 'bin/rustc'), 'RUSTC_WRAPPER': str(H / 'rustc-log.py'),
         'H_LOG': str(d / 'log'), 'H_CCLOG': str(d / 'cc'), 'H_REALCC': str(t['cc']), 'H_REALCXX': str(t['cxx']), 'AROS_GCC': str(t['cc']), 'AROS_AR': str(t['ar']), 'AROS_SDK': str(t['sdk']),
         'CARGO_BUILD_JOBS': '4', 'CARGO_INCREMENTAL': '0', '__CARGO_TESTS_ONLY_SRC_ROOT': str(STD),
         **c_tools(stem, cc=H / 'cc-log.py', cxx=H / 'cxx-log.py', ar=t['ar'], cflags=common + ' -DAPP_DEFINE=7', cxxflags=common + ' -DCXX_DEFINE=9')}
    e.update(extra or {}); return {k: v for k, v in e.items() if v is not None}


def cargo(d, js, env, verb='check', args=(), std='std,panic_abort', ws=WS, tdir=None):
    for n in ('log', 'cc'):
        shutil.rmtree(d / n, ignore_errors=True); (d / n).mkdir()
    r = subprocess.run([CARGO, verb, '--release', '--offline', '--locked', '-Zjson-target-spec', f'-Zbuild-std={std}', '--target', js, '--target-dir', tdir or d / 't', '--manifest-path', ws / 'Cargo.toml',
                        '--config', 'patch.crates-io.libc.path=' + json.dumps(str(SRC / 'library/libc-aros')), *args], cwd=d, env=env, capture_output=True, text=True)
    return r, [json.loads(p.read_text()) for p in (d / 'log').iterdir()], [json.loads(p.read_text()) for p in (d / 'cc').iterdir()]


def count(hay, needle):
    return sum(hay[i:i + len(needle)] == needle for i in range(len(hay) - len(needle) + 1))


# Cargo gives host units options of its own under these names.
CARGOS = {'-C panic', '-C opt-level', '-C debuginfo', '-C strip', '-C embed-bitcode', '-C lto', '-C codegen-units', '--check-cfg'}
def leaked(host_args, flags):
    """Flags of ours among a host unit's arguments, one by one."""
    ours = {(o, v) for o, v, _ in options(flags) if o not in CARGOS or 'aros_paths' in v}
    return sorted(f'{o} {v}'.strip() for o, v, _ in options(host_args) if (o, v) in ours)


def arrived(calls, flags):
    """All target units carry the list once, whole and in order; no host unit carries any part of it."""
    t = [c for c in calls if c['target']]; h = [c for c in calls if not c['target']]
    bad = [c['crate'] for c in t if count(c['args'], flags) != 1] + [f'{c["crate"]} (host): {x}' for c in h if (x := leaked(c['args'], flags))]
    names = {c['crate'] for c in t}
    miss = {'core', 'std', 'libc', 'dep', 'app'} - names
    return not bad and not miss and bool(h), f'{len(t)} target units, {len(h)} host units' + (f'; wrong: {bad}' if bad else '') + (f'; missing: {miss}' if miss else '')


CASES = {}
def case(f):
    CASES[f.__name__] = f; return f


def err(r):
    return ' | '.join(sorted({m.group(0).strip()[:170] for m in re.finditer(r'AROS-PATHS: [^\n]*', r.stderr) if 'compile_error' not in m.group(0)}))[:400] or r.stderr.strip()[-300:]


# ---- H1: the lists of the real consumers
def zed(d):
    out = d / 'out put'; out.mkdir(); s = out / 'mainline.specs'; s.write_text('%rename lib previous_lib\n\n*lib:\n%(previous_lib)\n\n')
    return [f'-Clink-arg=-specs={s}', f'--remap-path-prefix={HOME}=/home', f'--remap-path-prefix={HOME}/.cargo=/cargo', f'--remap-path-prefix={out}=/build']
def craft(d, panic='abort'):
    f = [f'-Cpanic={panic}', '--cfg', 'getrandom_backend="custom"', f'--remap-path-prefix={d}=/build', f'--remap-path-prefix={d}/src=/PdfCraft', f'--remap-path-prefix={HOME}/.cargo=/cargo',
         f'--remap-path-prefix={SRC}/library/libc-aros=/libc-aros', f'--remap-path-prefix={TC.resolve()}=/rust']
    return f + (['-Cforce-unwind-tables=yes', f'-Zpre-link-args={d}/pthread.o {d}/pthread_create.o'] if panic == 'unwind' else [])
def consumer(d, site, prof, app, std='std,panic_abort', verb='check'):
    js = spec(d, site, prof); flags, _ = compose(P[prof], app)
    r, calls, cc = cargo(d, js, env_for(d, site, js.stem, {'CARGO_ENCODED_RUSTFLAGS': SEP.join(flags)}), verb, std=std)
    ok, note = arrived(calls, flags)
    if r.returncode: return False, err(r)
    return ok, f'{len(flags)} arguments; {note}'
@case
def h1_zed_list_profile_A(d): return consumer(d, 'v1', 'A', zed(d))
@case
def h1_craft_list_v1_profile_B(d): return consumer(d, 'v1', 'B', craft(d))
@case
def h1_craft_list_v11_unwind_profile_B(d): return consumer(d, 'v11', 'B', craft(d, 'unwind'), 'std,panic_unwind')
@case
def h1_craft_list_pi_profile_B(d): return consumer(d, 'pi', 'B', craft(d))
@case
def h1_probe_list_with_app_check_cfg(d):
    return consumer(d, 'v1', 'B', ['--check-cfg=cfg(target_abi,values("abiv1"))', '--cfg', 'getrandom_backend="custom"'])
@case
def h1_spaces_and_special_characters(d):
    odd = d / 'a b;$HOME \'q\' "dq" ąż=x'; odd.mkdir()
    app = ['--cfg', 'note="two words; $HOME \'x\' ąż = \\\\"', '--check-cfg', 'cfg(note, values(any()))', f'--remap-path-prefix={odd}=/odd path', '-Clink-arg=-L' + str(odd)]
    ok, n = consumer(d, 'v1', 'B', app)
    if not ok: return ok, n
    # The same list through RUSTFLAGS is what we have today: it must be shown to break.
    js = d / 'x86_64-v1-pc.json'; r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {'RUSTFLAGS': ' '.join(app)}), tdir=d / 't2', std='core')
    return ok and r.returncode != 0, n + '; same list in RUSTFLAGS: ' + ('Cargo fails' if r.returncode else 'UNEXPECTEDLY accepted')
@case
def h1_specs_path_with_space_links(d):
    js = spec(d, 'v1', 'A'); flags, _ = compose(P['A'], zed(d))
    r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {'CARGO_ENCODED_RUSTFLAGS': SEP.join(flags)}), 'build')
    if r.returncode: return False, err(r)
    s = link_state(NM, d / 't' / js.stem / 'release/app'); return link_verdict(P['A'], s[0]) == 'pass', f'linked with a specs file under "out put"; link state {s[0]}'


# ---- H1: precedence with our nightly and a JSON target (core only)
def precedence(d, files='', env=None, cli=()):
    js = spec(d, 'v1', 'B'); (d / '.cargo').mkdir(exist_ok=True); (d / '.cargo/config.toml').write_text(files)
    mini = d / 'mini'; (mini / 'src').mkdir(parents=True); (mini / 'src/lib.rs').write_text('#![no_std]\n'); (mini / 'Cargo.toml').write_text('[package]\nname="app"\nversion="0.1.0"\nedition="2021"\n[workspace]\n')
    subprocess.run([CARGO, 'generate-lockfile', '--offline'], cwd=mini, env={'PATH': '/usr/bin:/bin', 'HOME': str(HOME)}, check=True, capture_output=True)
    e = env_for(d, 'v1', js.stem, env); (d / 'log').mkdir(exist_ok=True)
    r = subprocess.run([CARGO, 'check', '--offline', '-Zjson-target-spec', '-Zbuild-std=core', '--target', js, '--target-dir', d / 't', '--manifest-path', mini / 'Cargo.toml', *cli], cwd=d, env=e, capture_output=True, text=True)
    if r.returncode: return r.stderr[-300:]
    app = [json.loads(p.read_text()) for p in (d / 'log').iterdir()]; sets = {tuple(a for i, a in enumerate(c['args']) if a.startswith('s_') and c['args'][i - 1] == '--cfg') for c in app if c['target']}
    return ' '.join(sets.pop()) or 'none' if len(sets) == 1 else 'units differ: ' + str(sets)
B, T, C = '[build]\nrustflags=["--cfg","s_build"]\n', '[target.x86_64-v1-pc]\nrustflags=["--cfg","s_target"]\n', "[target.'cfg(all())']\nrustflags=[\"--cfg\",\"s_cfg\"]\n"
for name, files, env, cli, want in [
    ('build_and_cli', B, {}, ('--config', 'build.rustflags=["--cfg","s_cli"]'), 's_build s_cli'),
    ('build_and_build_env', B, {'CARGO_BUILD_RUSTFLAGS': '--cfg s_benv'}, (), 's_build s_benv'),
    ('build_and_target', B + T, {}, (), 's_target'),
    ('target_and_target_env', T, {'CARGO_TARGET_X86_64_V1_PC_RUSTFLAGS': '--cfg s_tenv'}, (), 's_target s_tenv'),
    ('target_and_cfg', B + T + C, {}, (), 's_target s_cfg'),
    ('rustflags_wins', B + T + C, {'RUSTFLAGS': '--cfg s_env'}, (), 's_env'),
    ('encoded_wins', B + T + C, {'RUSTFLAGS': '--cfg s_env', 'CARGO_BUILD_RUSTFLAGS': '--cfg s_benv', 'CARGO_ENCODED_RUSTFLAGS': '--cfg\x1fs_enc'}, ('--config', 'build.rustflags=["--cfg","s_cli"]'), 's_enc'),
    ('rustflags_empty', B + T + C, {'RUSTFLAGS': ''}, (), 'none'),
    ('encoded_empty', B + T + C, {'CARGO_ENCODED_RUSTFLAGS': ''}, (), 'none')]:
    def f(d, files=files, env=env, cli=cli, want=want):
        got = precedence(d, files, env, cli); return got == want, f'expected {want}; got {got}'
    CASES['h1_precedence_' + name] = f


# ---- H1: order of overlapping --remap-path-prefix
def remap(d, order):
    # The dependency lies outside the workspace, so Cargo gives rustc its absolute path.
    shutil.copytree(WS, d / 'ws'); (d / 'ext').mkdir(); shutil.move(d / 'ws/dep', d / 'ext/dep')
    m = d / 'ws/app/Cargo.toml'; m.write_text(m.read_text().replace('"../dep"', '"../../ext/dep"'))
    js = spec(d, 'v1', 'B'); r1 = f'--remap-path-prefix={d}/ext=/GENERAL'; r2 = f'--remap-path-prefix={d}/ext/dep=/SPECIFIC'
    flags, _ = compose(P['B'], [r1, r2] if order else [r2, r1])
    r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {'CARGO_ENCODED_RUSTFLAGS': SEP.join(flags)}), 'build', ws=d / 'ws')
    if r.returncode: return None, err(r), calls, flags
    data = (d / 't' / js.stem / 'release/app').read_bytes()
    return {x.decode() for x in re.findall(rb'/(?:GENERAL|SPECIFIC)[a-z/]*lib\.rs', data)}, '', calls, flags
@case
def h1_remap_general_then_specific(d):
    m, e, calls, fl = remap(d, True)
    if m is None: return False, e
    return arrived(calls, fl)[0] and m == {'/SPECIFIC/src/lib.rs'}, str(sorted(m))
@case
def h1_remap_specific_then_general(d):
    m, e, calls, fl = remap(d, False)
    if m is None: return False, e
    return arrived(calls, fl)[0] and m == {'/GENERAL/dep/src/lib.rs'}, str(sorted(m))


# ---- H2: unexpected_cfgs
def lint(d, flags, extra=None):
    # Lines from pm are left out: it is a host unit and never gets target flags.
    js = spec(d, 'v1', 'B'); r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {'CARGO_ENCODED_RUSTFLAGS': SEP.join(flags), **(extra or {})}), args=('-vv',))
    w = [x for x in re.findall(r'unexpected `cfg` condition name: `aros_paths`\s+--> (\S+)', r.stderr) if '/pm/' not in x and not x.startswith('pm/')]; std = [c for c in calls if c['crate'] == 'std']
    cap = [a for c in std for a in c['args'] if a.startswith('--cap-lints=')] or [c['args'][c['args'].index('--cap-lints') + 1] for c in std if '--cap-lints' in c['args']]
    return r, len(w), cap
@case
def h2_without_check_cfg(d):
    r, w, cap = lint(d, ['--cfg', 'aros_paths="unix"']); return r.returncode == 0 and w > 0, f'exit {r.returncode}, {w} warnings, std cap-lints {cap}'
@case
def h2_with_check_cfg(d):
    r, w, cap = lint(d, PROF['B']); return r.returncode == 0 and w == 0, f'exit {r.returncode}, {w} warnings, std cap-lints {cap}'
@case
def h2_deny_warnings_with_check_cfg(d):
    r, w, cap = lint(d, PROF['B'] + ['--check-cfg', 'cfg(getrandom_backend, values("custom"))', '-Dunexpected_cfgs']); return r.returncode == 0 and w == 0, f'exit {r.returncode}, {w} warnings'
@case
def h2_deny_without_check_cfg(d):
    r, w, cap = lint(d, ['--cfg', 'aros_paths="unix"', '-Dunexpected_cfgs']); return r.returncode != 0, f'exit {r.returncode}; ' + (re.search(r'could not compile[^\n]*', r.stderr) or ['?'])[0]


# ---- H3: plain cargo without the composer
def bypass(d, prof, env, want, extra=None):
    js = spec(d, 'v1', prof); r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {**env, **(extra or {})}))
    app = any(c['crate'] == 'app' and c['target'] for c in calls)
    if want is None: return r.returncode == 0, err(r) if r.returncode else 'builds'
    return r.returncode != 0 and want in r.stderr and not app, f'exit {r.returncode}; ' + err(r)
E = 'CARGO_ENCODED_RUSTFLAGS'; NB = {'H_NO_BUILD_GUARD': '1'}
for name, prof, env, want, extra in [
    ('good_A', 'A', {E: SEP.join(PROF['A'])}, None, None), ('good_B', 'B', {E: SEP.join(PROF['B'])}, None, None),
    ('no_flags', 'B', {}, 'AROS-PATHS:', None), ('user_rustflags', 'B', {'RUSTFLAGS': '-Copt-level=1'}, 'AROS-PATHS:', None),
    ('empty_rustflags', 'B', {'RUSTFLAGS': ''}, 'AROS-PATHS:', None), ('empty_encoded', 'B', {E: ''}, 'AROS-PATHS:', None),
    ('dos_flag_unix_json', 'B', {E: SEP.join(PROF['A'])}, 'needs unix, flags say "dos"', None), ('unix_flag_dos_json', 'A', {E: SEP.join(PROF['B'])}, 'needs dos, flags say "unix"', None),
    ('both_values_unix_first', 'B', {E: SEP.join(PROF['B'][:2] + PROF['A'])}, 'AROS-PATHS:', None), ('both_values_dos_first', 'A', {E: SEP.join(PROF['A'][:2] + PROF['B'])}, 'AROS-PATHS:', None),
    ('misspelt_value', 'B', {E: SEP.join(['--cfg', 'aros_paths="unx"', *CHECK])}, 'AROS-PATHS:', None),
    ('both_values_std_guard_alone', 'B', {E: SEP.join(PROF['B'][:2] + PROF['A'])}, 'two path profiles', NB), ('no_flags_std_guard_alone', 'B', {}, 'no path profile', NB)]:
    CASES['h3_' + name] = lambda d, p=prof, e=env, w=want, x=extra: bypass(d, p, e, w, x)
@case
def h3_composer_foreign_sources(d):
    """Each source alone: stops and names it; imported: in the list; declined: in the record."""
    out = []; x = ['--cfg', 'foreign']; base = {'PATH': '/usr/bin:/bin', 'HOME': str(HOME), 'CARGO_HOME': str(d / 'ch'), 'RUSTC': str(TC / 'bin/rustc')}
    toml = 'rustflags=["--cfg","foreign"]\n'
    for name, where, files, env, cli in [
        ('env RUSTFLAGS', '', '', {'RUSTFLAGS': '--cfg foreign'}, ()), ('env CARGO_BUILD_RUSTFLAGS', '', '', {'CARGO_BUILD_RUSTFLAGS': '--cfg foreign'}, ()),
        ('env CARGO_ENCODED_RUSTFLAGS', '', '', {E: '--cfg\x1fforeign'}, ()), ('env CARGO_TARGET_X86_64_V1_PC_RUSTFLAGS', '', '', {'CARGO_TARGET_X86_64_V1_PC_RUSTFLAGS': '--cfg foreign'}, ()),
        ('config build.rustflags', 'p/q/.cargo', '[build]\n' + toml, {}, ()), ('config target.x86_64-v1-pc.rustflags', 'p/q/.cargo', '[target.x86_64-v1-pc]\n' + toml, {}, ()),
        ('config target.cfg(all()).rustflags', 'p/q/.cargo', "[target.'cfg(all())']\n" + toml, {}, ()), ('config build.rustflags', 'p/.cargo', '[build]\n' + toml, {}, ()),
        ('config build.rustflags', 'ch', '[build]\n' + toml, {}, ()), ('config profile.release.rustflags', 'p/q/.cargo', '[profile.release]\n' + toml, {}, ()),
        ('config build.rustflags', '', '', {}, ('--config', 'build.rustflags=["--cfg","foreign"]')), ('config build.rustflags', '', '', {}, ('--config=build.rustflags=["--cfg","foreign"]',)), ('env RUSTFLAGS', '', '', {'RUSTFLAGS': ''}, ())]:
        for n in ('p', 'ch'): shutil.rmtree(d / n, ignore_errors=True)
        (d / 'p/q').mkdir(parents=True); (d / 'ch').mkdir()
        if where: (d / where).mkdir(parents=True, exist_ok=True); (d / where / 'config.toml').write_text(files)
        f = foreign(CARGO, d / 'p/q', {**base, **env}, cli); want = [] if env.get('RUSTFLAGS') == '' else x
        try: compose(P['B'], [], f); stop = False
        except Refused as e: stop = name in str(e)
        imp = compose(P['B'], ['-Copt-level=3'], f, [name])[0] == PROF['B'] + ['-Copt-level=3'] + want
        fl, rec = compose(P['B'], [], f, declined={name: 'test'}); dec = fl == PROF['B'] and rec['declined'][name]['flags'] == want
        out.append((name + (' in ' + where if where else ' cli' if cli else ' empty' if env.get('RUSTFLAGS') == '' else ''), stop and imp and dec and list(f) == [name]))
    return all(o for _, o in out), f'{sum(o for _, o in out)}/{len(out)} sources' + ''.join('; failed: ' + n for n, o in out if not o)
@case
def h3_composer_refuses_profile_flags(d):
    bad = [['--cfg', 'aros_paths="dos"'], ['--cfg', 'aros_paths="unix"'], ['--cfg=aros_paths="dos"'], ['--check-cfg', 'cfg(aros_paths)'], ['-Clink-arg=-nix'], ['-C', 'link-arg=-nix'], ['-Clink-args=-L/x -nix'], ['-Zpre-link-args=a.o -nix'], ['-Zpre-link-arg=-nix'], ['-Cx=1', 'a\x1fb'], ['']]
    good = [['--cfg', 'my_aros_paths_x'], ['-Clink-arg=-L/opt/x-nix'], ['--remap-path-prefix=/a-nix=/b'], ['-Clink-arg=-specs=/a b/nix.specs']]
    def refused(a):
        try: compose(P['B'], a); return False
        except Refused: return True
    miss = [a for a in bad if not refused(a)] + [a for a in good if refused(a)]; return not miss, f'{len(bad)} refused, {len(good)} accepted' + (f'; wrong {miss}' if miss else '')
@case
def h3_no_dedup_and_order(d):
    app = ['-Copt-level=1', '--remap-path-prefix=/a=/b', '-Copt-level=3', '--remap-path-prefix=/a=/c', '--remap-path-prefix=/a=/b']; f, _ = compose(P['A'], app)
    return f == PROF['A'] + app, 'repeated arguments kept in place'


# ---- H4: names from the JSON stem, C arguments, pre-link-args
def ccargs(cc, d, stem):
    a = [x for x in cc if any('c.c' in y for y in x)]
    return [re.sub(r'[^ ]*/t/' + re.escape(stem) + r'/[^ ]*', 'OUT', re.sub(r'[0-9a-f]{16}-', '', y)).replace(str(d), 'D') for y in (a[0] if a else [])]
@case
def h4_names_follow_the_stem(d):
    old = 'x86_64-aros'; new = 'x86_64-v1-pc-dos'; res = {}; hint = ''
    for key, stem, names in (('old', old, old), ('derived', new, new), ('stale', new, old), ('stale_cflags', new, old)):
        q = d / key; q.mkdir(); js = spec(q, 'v1', 'A', stem); fix = {'CC_x86_64_v1_pc_dos': str(H / 'cc-log.py'), 'AR_x86_64_v1_pc_dos': str(SITE['v1']['ar'])} if key == 'stale_cflags' else {}
        r, _, cc = cargo(q, js, env_for(q, 'v1', names, {E: SEP.join(PROF['A']), **NB, **fix}))
        res[key] = ccargs(cc, q, stem)
        if key == 'stale': hint = f'stale names: exit {r.returncode}, our compiler called {len(cc)} times, ' + (re.search(r'(error: unsupported|error: unknown|error occurred in cc-rs)[^\n]{0,160}', r.stderr) or ['no message'])[0]
        elif key == 'stale_cflags': hint += f'; only CFLAGS stale: exit {r.returncode}, define lost: ' + str('-DAPP_DEFINE=7' not in res[key])
        elif r.returncode: return False, key + ': ' + err(r)
    n = lambda a: [x for x in a if not x.startswith('--target')]
    return bool(res['old']) and n(res['old']) == n(res['derived']) and '-DAPP_DEFINE=7' in res['derived'] and '-DAPP_DEFINE=7' not in res['stale'] + res['stale_cflags'], f'{len(res["old"])} C arguments equal before and after the rename; ' + hint
@case
def h4_pre_link_args_keep_both(d):
    b = json.loads(json.dumps(BASE['v1'])); b['pre-link-args'] = {'gnu-cc': ['-nix']}
    ok = target_spec(b, P['B'], 'gcc', ['--sysroot=/s', '/x y/a.o'])['pre-link-args']['gnu-cc'] == ['--sysroot=/s', '/x y/a.o', '-nix']
    for args in ((b, P['A'], 'g', ['--sysroot=/s']), (NONIX, P['A'], 'g', ['--sysroot=/s', '-nix']), (NONIX, P['B'], 'g')):
        try: target_spec(*args); ok = False
        except Refused: pass
    return ok, 'site and profile values kept; three contradictions refused'
@case
def h4_linker_variable_overrides_json(d):
    js = spec(d, 'v1', 'B'); r, _, _ = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(PROF['B']), 'CARGO_TARGET_X86_64_V1_PC_LINKER': '/nonexistent/linker'}), 'build')
    return '/nonexistent/linker' in r.stderr and r.returncode != 0, 'CARGO_TARGET_<STEM>_LINKER replaces the linker of the JSON, so the composer has to check it as well'


# ---- what Cargo accepts and the composer has to stop
@case
def h5_config_equals_spelling_reaches_rustc(d):
    """Cargo takes --config=KEY=VALUE too, so foreign_sources() must read it."""
    got = precedence(d, B, {}, ('--config=build.rustflags=["--cfg","s_cli"]',)); return got == 's_build s_cli', got
@case
def h5_linker_flag_overrides_json(d):
    js = spec(d, 'v1', 'B'); out = []
    for i, f in enumerate((['-Clinker=/nonexistent/linker'], ['-C', 'linker=/nonexistent/linker'])):
        r, _, _ = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(PROF['B'] + f)}), 'build', tdir=d / f't{i}')
        try: compose(P['B'], f); refused = False
        except Refused: refused = True
        out.append(r.returncode != 0 and '/nonexistent/linker' in r.stderr and refused)
    return all(out), 'both spellings replace the linker in rustc; compose() refuses both'
@case
def h5_host_leak_is_noticed(d):
    """arrived() must see one leaked flag, not only the whole list."""
    app = ['--cfg', 'getrandom_backend="custom"', '--remap-path-prefix=/a=/b', '-Clink-arg=-L/x']; flags = PROF['B'] + app
    unit = lambda c, a, t: {'crate': c, 'args': ['--crate-name', c, *a], 'target': t}
    good = [unit(c, flags, True) for c in ('core', 'std', 'libc', 'dep', 'app')]; clean = ['-C', 'panic=abort', '-Copt-level=3']
    single = [app[:2], app[2:3], ['-C', 'link-arg=-L/x'], ['--cfg=getrandom_backend="custom"'], PROF['B'][:2]]
    missed = [x for x in single if arrived(good + [unit('pm', clean + x, False)], flags)[0]]
    return arrived(good + [unit('pm', clean, False)], flags)[0] and not missed, f'{len(single)} single flags' + (f'; missed {missed}' if missed else '')
@case
def h5_cxx_names_follow_the_stem(d):
    js = spec(d, 'v1', 'A'); env = env_for(d, 'v1', js.stem, {E: SEP.join(PROF['A'])}); r, _, cc = cargo(d, js, env)
    if r.returncode: return False, err(r)
    cxx = [a for a in cc if any('cxx.cc' in y for y in a)]; got = len(cxx) == 1 and '-DCXX_DEFINE=9' in cxx[0] and '-DAPP_DEFINE=7' not in cxx[0]
    check_environment(env, js.stem); stale = {**env, 'CXXFLAGS_x86_64_v1_pc': env['CXXFLAGS_x86_64_v1_pc_dos']}
    try: check_environment(stale, js.stem); stopped = False
    except Refused: stopped = True
    return got and stopped, 'CXX_ and CXXFLAGS_ reach the C++ compiler; a stale CXXFLAGS_ stops'
@case
def h5_linker_arguments_with_spaces(d):
    """The linker's own argv, not what Cargo was asked."""
    lib = d / 'lib dir'; lib.mkdir(); flags, _ = compose(P['B'], [*zed(d), '-Clink-arg=-L' + str(lib)]); js = spec(d, 'v1', 'B')
    s = json.loads(js.read_text()); s['pre-link-args']['gnu-cc'].insert(0, '-L' + str(d / 'pre dir')); (d / 'pre dir').mkdir(); js.write_text(json.dumps(s))
    r, _, cc = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(flags)}), 'build')
    if r.returncode: return False, err(r)
    link = [a for a in cc if '-nix' in a]
    want = [f'-specs={d}/out put/mainline.specs', f'-L{lib}', f'-L{d}/pre dir', '-nix']
    return len(link) == 1 and all(link[0].count(w) == 1 for w in want), f'{len(link)} link; ' + ', '.join('whole' if link and link[0].count(w) == 1 else 'LOST ' + w for w in want)
@case
def h5_undetermined_stops_a_release(d):
    js = spec(d, 'v1', 'B'); r, _, _ = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(PROF['B'])}), 'build')
    if r.returncode: return False, err(r)
    f = d / 't' / js.stem / 'release/app'; s = d / 'stripped'; subprocess.run([SITE['v1']['strip'], '-o', s, f], check=True); rows = []
    for name, args, want in (('right', (P['B'], NM, f), 'pass'), ('wrong', (P['A'], NM, f), 'stop'), ('stripped', (P['B'], NM, s), 'stop'), ('stripped, not a release', (P['B'], NM, s, False), 'undetermined')):
        try: got = require_link(*args)
        except Refused: got = 'stop'
        rows.append((name, got, got == want))
    return all(x[2] for x in rows), ', '.join(f'{n}: {g}' for n, g, _ in rows)


# ---- switching profiles with the cache kept
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()[:12]
def marks(p):
    b = p.read_bytes(); syms = subprocess.run([NM, p], capture_output=True, text=True).stdout
    app = 'dos' if b'MARK-APP-dos' in b else 'unix'; dep = 'dos' if b'MARK-DEP-dos' in b else 'unix'; std = {x for x in ('DOS', 'UNIX') if 'AROS_STD_PATHS_' + x in syms}
    return app, dep, ''.join(sorted(std)).lower(), link_state(NM, p)[0]
def switch(d, seq, same_stem):
    rows = []; ok = True; first = {}
    for i, prof in enumerate(seq):
        js = spec(d, 'v1', prof, 'x86_64-v1-pc' if same_stem else None)
        r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(PROF[prof]), **(NB if same_stem else {})}), 'build')
        if r.returncode: return False, err(r)
        p = d / 't' / js.stem / 'release/app'; m = marks(p); h = sha(p); want = ('dos', 'dos', 'dos', 'no-nix') if prof == 'A' else ('unix', 'unix', 'unix', 'nix')
        good = m == want and first.setdefault(prof, h) == h; ok &= good
        rows.append(f'{prof}: {len(calls)} rustc calls, {h}, {"right" if good else "WRONG " + str(m)}')
    return ok, '; '.join(rows)
@case
def aba_two_json_files(d): return switch(d, 'ABAB', False)
@case
def aba_one_json_name(d): return switch(d, 'ABAB', True)
@case
def aba_only_nix_changes_same_name(d):
    rows = []; ok = True
    for nix in (False, True, False):
        js = spec(d, 'v1', 'B' if nix else 'A', 'x86_64-v1-pc'); r, calls, _ = cargo(d, js, env_for(d, 'v1', js.stem, {E: SEP.join(PROF['B'])}), 'build')
        if r.returncode: return False, err(r)
        s = link_state(NM, d / 't/x86_64-v1-pc/release/app')[0]; ok &= s == ('nix' if nix else 'no-nix'); rows.append(f'nix={nix}: {len(calls)} calls, {s}')
    return ok, '; '.join(rows)


# ---- __nixmain before and after stripping
@case
def nix_states(d):
    fails = []; rows = []; strip = str(SITE['v1']['strip'])
    for prof in 'AB':
        q = d / prof; q.mkdir(); js = spec(q, 'v1', prof); r, _, _ = cargo(q, js, env_for(q, 'v1', js.stem, {E: SEP.join(PROF[prof])}), 'build')
        if r.returncode: return False, err(r)
        f = q / 't' / js.stem / 'release/app'; made = {'as linked': f}; good = 'PASS'; other = 'B' if prof == 'A' else 'A'
        for n, a in (('strip-unneeded', ['--strip-unneeded', '--remove-section', '.comment']), ('strip-debug', ['-g']), ('strip-all', []), ('drop-nixmain', ['-N', '__nixmain'])):
            made[n] = q / n; x = subprocess.run([strip, *a, '-o', made[n], f], capture_output=True, text=True)
            if x.returncode: rows.append(f'{prof} {n}: strip refused'); del made[n]
        made['truncated'] = q / 'trunc'; made['truncated'].write_bytes(f.read_bytes()[:200000]); made['not a program'] = q / 'txt'; made['not a program'].write_text('__nixmain')
        for n, p in made.items():
            s, why = link_state(NM, p); got = link_verdict(P[prof], s).upper(); swapped = link_verdict(P[other], s).upper()
            want = ('PASS', 'FAIL') if n in ('as linked', 'strip-unneeded', 'strip-debug') or (n == 'drop-nixmain' and prof == 'A') else ('UNDETERMINED',) * 2
            rows.append(f'{prof} {n}: {got}, as {other} {swapped}' + (f' ({why})' if why else ''))
            if (got, swapped) != want: fails.append(rows[-1])
    return not fails, '; '.join(rows) + (' FAILS ' + str(fails) if fails else '')


def main():
    W.mkdir(parents=True, exist_ok=True)
    if not STD.exists():
        STD.parent.mkdir(); subprocess.run(['cp', '-cR', SRC / 'library', SRC / 'src', STD.parent], check=True); subprocess.run([sys.executable, H / 'guard-std.py', STD], check=True)
    todo = [n for n in CASES if not only or n.startswith(tuple(only))]
    def go(n):
        d = W / n; shutil.rmtree(d, ignore_errors=True); d.mkdir(); t = time.time()
        try: ok, note = CASES[n](d)
        except Exception as e: ok, note = False, f'{type(e).__name__}: {e}'
        r = {'name': n, 'ok': bool(ok), 'seconds': round(time.time() - t, 1), 'note': note.replace(str(W), 'WORK').replace(str(HOME), '~')}
        print(('ok   ' if ok else 'FAIL ') + f'{n} ({r["seconds"]} s): {r["note"]}', flush=True); return r
    with ThreadPoolExecutor(5) as ex: res = list(ex.map(go, todo))
    Path(sys.argv[3]).write_text(json.dumps(res, indent=1, ensure_ascii=False) + '\n'); print(sum(r['ok'] for r in res), 'of', len(res))
    return any(not r['ok'] for r in res)


if __name__ == '__main__': sys.exit(main())
