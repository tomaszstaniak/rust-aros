#!/usr/bin/env python3
"""Compose the rustc flags of an AROS build, for every build tool.

Cargo takes rustflags from one source and drops the others without a word. A
path profile (which path names std reads and posixc returns) is partly a
rustc flag, so a flag set elsewhere could silently undo it. compose() joins
the profile's flags and the application's into one ordered list, which goes
to Cargo through CARGO_ENCODED_RUSTFLAGS only; every other source is imported
or declined by name, or stops the build.

Typical use in a build tool:

    profile = PROFILES['unix']
    found = foreign_sources(cargo, project, env, cargo_args, stem, cfgs)
    flags, record = compose(profile, app_flags, found, imported=[...], declined={...})
    check_environment(env, stem)
    env = {**clean(env), 'CARGO_ENCODED_RUSTFLAGS': encode(flags), **c_tools(stem, cc=..., cflags=...)}
    spec = target_spec(base, profile, linker, ['--sysroot=...'])
    ... cargo build ...
    require_link(profile, nm, program)      # before the symbols are stripped

Arguments are lists throughout; nothing is split at spaces, de-duplicated or
reordered: of several --remap-path-prefix that match, rustc uses the last.
"""
import copy
import json
import re
import subprocess
from dataclasses import dataclass

SEP = '\x1f'
C_TOOLS = ('CC', 'CXX', 'AR', 'CFLAGS', 'CXXFLAGS')
# Target names (JSON stems) of ours that do not contain "aros".
STEMS = ('x86_64-v1-pc', 'x86_64-v1-pc-dos', 'x86_64-v11', 'aarch64-v1-raspi-unix', 'aarch64-v1-raspi')


class Refused(Exception):
    """The build must not go on; the text says what to change."""


@dataclass(frozen=True)
class Profile:
    """A path profile: std's grammar and the names posixc uses, together."""
    name: str
    nix: bool

    @property
    def rustflags(self):
        return ['--cfg', f'aros_paths="{self.name}"', '--check-cfg', 'cfg(aros_paths, values("unix", "dos"))']


PROFILES = {'unix': Profile('unix', True), 'dos': Profile('dos', False)}


def options(args):
    """Yield (option, value, index) for rustc arguments, however spelt.

    -Ckey=v, -C key=v, --codegen key=v and --codegen=key=v are one option to
    rustc, and it takes - and _ alike in the key.
    """
    i = 0
    while i < len(args):
        a, start = args[i], i
        for short, name in (('-C', 'codegen'), ('-Z', 'unstable')):
            if a.startswith(short) or a == '--' + name or a.startswith(f'--{name}='):
                if a in (short, '--' + name):
                    i += 1
                    body = args[i] if i < len(args) else ''
                else:
                    body = a[len(short):] if a.startswith(short) else a.partition('=')[2]
                key, _, value = body.strip().partition('=')
                yield f'{short} {key.replace("_", "-")}', value, start
                break
        else:
            if a in ('--cfg', '--check-cfg'):
                i += 1
                yield a, args[i] if i < len(args) else '', start
            elif a.startswith(('--cfg=', '--check-cfg=')):
                yield *a.split('=', 1), start
            else:
                yield a, '', start
        i += 1


def owned(args):
    """The first argument that only the profile may set, or None."""
    for option, value, index in options(args):
        if option in ('--cfg', '--check-cfg') and re.search(r'\baros_paths\b', value):
            return value
        if option in ('-C linker', '-C linker-flavor'):
            return f'{option}={value}'
        if re.fullmatch(r'-[CZ] (pre-|post-|late-)?link-args?', option) and '-nix' in re.split(r'[\s,=]+', value):
            return f'{option}={value}'
        # rustc reads more arguments from such a file, unseen by this check.
        if option.startswith('@'):
            return option
    return None


def _matches(expression, cfgs):
    """Evaluate the inside of a cfg(...) against rustc's --print cfg lines."""
    tokens = re.findall(r'"(?:[^"\\]|\\.)*"|\w+|[(),=]', expression)
    pos = 0

    def take(expected=None):
        nonlocal pos
        token = tokens[pos] if pos < len(tokens) else None
        if token is None or expected and token != expected:
            raise Refused(f'cannot read cfg({expression})')
        pos += 1
        return token

    def predicate():
        nonlocal pos
        name = take()
        if name in ('all', 'any', 'not') and pos < len(tokens) and tokens[pos] == '(':
            take('(')
            results = []
            while pos < len(tokens) and tokens[pos] != ')':
                results.append(predicate())
                if pos < len(tokens) and tokens[pos] == ',':
                    pos += 1
            take(')')
            return all(results) if name == 'all' else any(results) if name == 'any' else not results[0]
        if pos < len(tokens) and tokens[pos] == '=':
            take('=')
            return f'{name}={take()}' in cfgs
        return name == 'true' or name in cfgs

    result = predicate()
    if pos != len(tokens):
        raise Refused(f'cannot read cfg({expression})')
    return result


def _words(value):
    return value if isinstance(value, list) else value.split()


def cargo_configs(cargo_args):
    """The --config arguments of a cargo command line, in both spellings."""
    found, i = [], 0
    while i < len(cargo_args) and cargo_args[i] != '--':
        if cargo_args[i] == '--config' and i + 1 < len(cargo_args):
            i += 1
            found.append(cargo_args[i])
        elif cargo_args[i].startswith('--config='):
            found.append(cargo_args[i].partition('=')[2])
        i += 1
    return found


def _env_stem(stem):
    return re.sub(r'[-.]', '_', stem).upper()


def _flag_variable(name):
    return name in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS') or \
        re.fullmatch(r'CARGO_TARGET_.+_RUSTFLAGS', name) is not None


def clean(env):
    """The environment without any source of rustflags."""
    return {k: v for k, v in env.items() if not _flag_variable(k)}


def foreign_sources(cargo, cwd, env, cargo_args=(), stem=None, cfgs=(), skipped=None):
    """Every rustflags source Cargo would have read, as {name: [flags]}.

    `cfgs` are the lines of `rustc --print cfg` for the target. target.*
    entries for other targets go to the list `skipped`; without `stem` every
    entry counts. A linker set for this target is refused: the profile's
    target file names it.
    """
    found = {}
    for name, value in sorted(env.items()):
        if not _flag_variable(name):
            continue
        per_target = re.fullmatch(r'CARGO_TARGET_(.+)_RUSTFLAGS', name)
        if per_target and stem and per_target[1] != _env_stem(stem):
            if skipped is not None:
                skipped.append('env ' + name)
            continue
        encoded = name == 'CARGO_ENCODED_RUSTFLAGS'
        found['env ' + name] = (value.split(SEP) if value else []) if encoded else value.split()
    if stem and f'CARGO_TARGET_{_env_stem(stem)}_LINKER' in env:
        raise Refused(f'CARGO_TARGET_{_env_stem(stem)}_LINKER replaces the linker of the target file; remove it')
    configs = [x for c in cargo_configs(cargo_args) for x in ('--config', c)]
    run = subprocess.run([str(cargo), '-Zunstable-options', 'config', 'get', '--format', 'json', *configs],
                         cwd=cwd, env=clean(env), capture_output=True, text=True)
    if run.returncode:
        raise Refused('cannot read the Cargo configuration: ' + run.stderr.strip())
    config = json.loads(run.stdout)
    if 'rustflags' in config.get('build', {}):
        found['config build.rustflags'] = _words(config['build']['rustflags'])
    for target, entry in config.get('target', {}).items():
        if not isinstance(entry, dict):
            continue
        expression = re.fullmatch(r'\s*cfg\((.*)\)\s*', target, re.S)
        applies = stem is None or (_matches(expression[1], set(cfgs)) if expression else target == stem)
        for key in ('rustflags', 'linker'):
            if key not in entry:
                continue
            name = f'config target.{target}.{key}'
            if not applies:
                if skipped is not None:
                    skipped.append(name)
            elif key == 'linker':
                raise Refused(f'{name} replaces the linker of the target file; remove it')
            else:
                found[name] = _words(entry[key])
    for profile, entry in config.get('profile', {}).items():
        if isinstance(entry, dict) and 'rustflags' in entry:
            found[f'config profile.{profile}.rustflags'] = _words(entry['rustflags'])
    return found


def compose(profile, app, found=None, imported=(), declined=None):
    """Return (flags, record): the profile's, the application's, the imported.

    `declined` maps the name of a source to the reason for leaving it out.
    The record belongs in the build manifest.
    """
    found, declined = dict(found or {}), dict(declined or {})
    both = [n for n in imported if n in declined]
    if both:
        raise Refused('both imported and declined: ' + ', '.join(both))
    left = [n for n in found if n not in imported and n not in declined]
    if left:
        raise Refused('undeclared source of rustflags: ' + ', '.join(left))
    parts = [('profile', profile.rustflags), ('app', list(app))]
    parts += [(n, found[n]) for n in imported if n in found]
    for origin, flags in parts[1:]:
        taken = owned(flags)
        if taken:
            raise Refused(f'{origin}: {taken} is set by the profile only')
    flags = [(origin, f) for origin, part in parts for f in part]
    if any(SEP in f for _, f in flags):
        raise Refused('an argument contains the separator 0x1f')
    if any(not f for _, f in flags):
        raise Refused('empty argument')
    record = {
        'profile': profile.name,
        'flags': [{'origin': o, 'flag': f} for o, f in flags],
        'declined': {n: {'reason': declined[n], 'flags': found[n]} for n in declined if n in found},
    }
    return [f for _, f in flags], record


def encode(flags):
    return SEP.join(flags)


def c_tools(stem, **values):
    """Variables of the cc crate for this target, from cc=, cxx=, ar=, cflags=, cxxflags=."""
    names = {tool.lower(): f'{tool}_{stem.replace("-", "_")}' for tool in C_TOOLS}
    return {names[k]: str(v) for k, v in values.items() if v is not None}


def check_environment(env, stem, stems=STEMS):
    """Stop on C tool variables that belong to another AROS target.

    The cc crate looks its variables up by target name. After a rename a left
    CFLAGS_<old name> is ignored and its defines vanish from the C code,
    without an error.
    """
    mine = stem.replace('-', '_')
    known = {s.replace('-', '_') for s in stems}
    seen = {}
    for name in sorted(env):
        match = re.fullmatch('(' + '|'.join(C_TOOLS) + ')_(.+)', name)
        if not match:
            continue
        suffix = match[2].replace('-', '_')
        if suffix == mine:
            other = seen.setdefault(match[1], name)
            if env[other] != env[name]:
                raise Refused(f'{other} and {name} differ')
        elif suffix in known or 'aros' in suffix.lower():
            raise Refused(f'{name} is for another AROS target; this one is {stem}')


def target_spec(base, profile, linker, site_link_args=(), late_link_args=()):
    """The target JSON for a build: the profile's file plus this site's values.

    `site_link_args` go in front of the file's own pre-link-args, each a whole
    argument. Only the profile decides about -nix.
    """
    spec = copy.deepcopy(base)
    before = spec.get('pre-link-args', {}).get('gnu-cc', [])
    if any('-nix' in re.split(r'[\s,=]+', a) for a in [*site_link_args, *late_link_args]):
        raise Refused('-nix among the site values; the profile sets it')
    if ('-nix' in before) != profile.nix:
        raise Refused(f'the target file and the path profile "{profile.name}" disagree about -nix')
    joined = [*map(str, site_link_args), *before]
    if joined:
        spec.setdefault('pre-link-args', {})['gnu-cc'] = joined
    else:
        spec.pop('pre-link-args', None)  # rustc does not load a file with an empty list
    spec['linker'] = str(linker)
    if late_link_args:
        spec.setdefault('late-link-args', {})['gnu-cc'] = [str(a) for a in late_link_args]
    return spec


def link_state(nm, program):
    """('nix' | 'no-nix' | 'mixed' | 'undetermined', reason) for a linked program.

    -nix links posixc's start-up object, which defines __nixmain and
    __main_function_ptr. Without the start-up symbols nothing can be said: a
    stripped program is not a program without -nix. 'mixed': std was built for
    the other path profile than the start-up code.
    """
    run = subprocess.run([str(nm), str(program)], capture_output=True, text=True)
    if run.returncode:
        return 'undetermined', 'nm failed: ' + run.stderr.strip()
    symbols = {}
    for line in run.stdout.splitlines():
        words = line.split()
        if len(words) >= 2:
            symbols[words[-1]] = words[-2]
    if '__startup_entry' not in symbols or '__main_function_ptr' not in symbols:
        return 'undetermined', 'no start-up symbols (stripped, or not an AROS program)'
    pointer, nix = symbols['__main_function_ptr'], symbols.get('__nixmain')
    if nix == 'T' and pointer == 'D':
        state = 'nix'
    elif nix is None and '__posixc_nixmain' not in symbols and pointer in 'VW':
        state = 'no-nix'
    else:
        return 'undetermined', f'signals disagree: __nixmain={nix} __main_function_ptr={pointer}'
    # Markers of a std made by tools/common-sysroot.py; other stds have none.
    std = {name for name in PROFILES if f'__aros_std_paths_{name}' in symbols}
    if std and std != {name for name, p in PROFILES.items() if p.nix == (state == 'nix')}:
        return 'mixed', f'std follows the path profile {"+".join(sorted(std))}, the start-up code is {state}'
    return state, ''


def link_verdict(profile, state):
    """'pass', 'fail' or 'undetermined'."""
    if state == 'undetermined':
        return state
    return 'pass' if state == ('nix' if profile.nix else 'no-nix') else 'fail'


def require_link(profile, nm, program, release=True):
    """Check a program before its symbols are stripped; return the verdict.

    A wrong program always stops the build. One that cannot be judged stops a
    release build.
    """
    state, reason = link_state(nm, program)
    verdict = link_verdict(profile, state)
    if verdict == 'fail':
        raise Refused(f'{program}: linked as "{state}", the path profile is "{profile.name}"' + (f': {reason}' if reason else ''))
    if verdict == 'undetermined' and release:
        raise Refused(f'{program}: path profile undetermined, {reason}')
    return verdict
