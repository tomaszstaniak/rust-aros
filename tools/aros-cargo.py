#!/usr/bin/env python3
"""Run cargo for an AROS target profile, or check what it linked.

    aros-cargo.py PROFILE --toolchain NAME|DIR --cc PATH --sdk DIR --out DIR
                  [--ar PATH] [--flag RUSTC_FLAG]... [--decline SOURCE=REASON]...
                  [--panic abort|unwind [--unwinder OBJECT]] -- build|check|rustc CARGO_ARGUMENTS...
    aros-cargo.py PROFILE --nm PATH --check PROGRAM

PROFILE is the name of a file in profiles/ whose std follows a path profile
(docs/profiles.md). The first form checks that the sysroot is the one this
checkout makes, writes DIR/PROFILE.json with the linker and SDK of this
machine, composes the rustc flags (docs/cargo-flags.md), sets the variables
of the cc crate and runs cargo in the current directory. The flag record goes
to DIR/flags.json. The program ends up in
CARGO_TARGET_DIR/PROFILE/release/ as usual.

--panic unwind needs an unwinder that works. The Pi toolchain has none, and
x86_64 ABIv1 compilers made before AROS commit 52bab89955 (13 September 2026)
have one that ends the program at the first panic; both are refused. With such
a compiler, --unwinder links a repaired unwind-dw2.o in front of its libgcc.

The second form checks that a program, before its symbols are stripped, was
linked for the profile.
"""
import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cargo_flags
import sysroot_contract

ROOT = Path(__file__).resolve().parents[1]


def sysroot_of(toolchain):
    if os.path.isdir(toolchain):
        return Path(toolchain).absolute()
    return Path(subprocess.check_output(['rustup', 'run', toolchain, 'rustc', '--print', 'sysroot'], text=True).strip())


def compiler(cc, arch, out):
    """The C compiler to give to rustc and cc-rs.

    Both derive Clang's --target from the Rust target; its "abiv1" environment
    is unknown to Clang, and the AArch64 driver selects the target itself.
    """
    if arch != 'aarch64':
        return cc
    wrapper = out / 'aarch64-aros-cc'
    wrapper.write_text('#!/bin/sh\nfor a do shift; case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac; done\n'
                       f'exec {shlex.quote(str(cc))} "$@"\n')
    wrapper.chmod(0o755)
    return wrapper


def unwinder_works(nm, cc=None, unwinder=None):
    """Does this unwind-dw2.o, or the one in the compiler's libgcc, know the register sizes?"""
    where = unwinder or subprocess.check_output([cc, '-print-libgcc-file-name'], text=True).strip()
    names = subprocess.run([nm, where], capture_output=True, text=True, check=True).stdout.splitlines()
    return any(line.split()[-1:] == ['dwarf_reg_size_table'] for line in names)


def prepare(name, sysroot, cc, ar, sdk, out, app_flags=(), cargo_args=(), declined=None, env=None, panic='abort',
            unwinder=None):
    """Write the target file and return (cargo command, environment, record)."""
    paths = sysroot_contract.PROFILES.get(name)
    if paths is None:
        raise cargo_flags.Refused(f'{name} is not a profile with std path rules; choose from ' +
                                  ', '.join(n for n, p in sysroot_contract.PROFILES.items() if p))
    try:
        sysroot_contract.validate(sysroot, name)
    except ValueError as error:
        raise cargo_flags.Refused(f'{error}; make one with tools/common-sysroot.py') from error
    env = dict(os.environ if env is None else env)
    profile = cargo_flags.PROFILES[paths]
    base = json.loads((ROOT / f'profiles/{name}.json').read_text())
    if unwinder and panic != 'unwind':
        raise cargo_flags.Refused('--unwinder is for --panic unwind')
    if panic == 'unwind':
        if base['arch'] != 'x86_64':
            raise cargo_flags.Refused(f'{name}: the toolchain has no unwinder; build with --panic abort')
        if not unwinder_works(cc.with_name(cc.name.replace('gcc', 'nm')), cc, unwinder):
            raise cargo_flags.Refused(f'{unwinder or cc}: the unwinder has no register sizes, so the first panic would '
                                      'end the program; use a compiler with AROS commit 52bab89955 or --unwinder')
    out.mkdir(parents=True, exist_ok=True)
    cc = compiler(cc, base['arch'], out)
    # ABIv11 programs get their libraries from libc-aros's build script.
    late = ['-lpthread'] if base.get('abi') == 'abiv1' else []
    base['panic-strategy'] = panic
    target = out / f'{name}.json'
    text = json.dumps(cargo_flags.target_spec(base, profile, cc, [f'--sysroot={sdk}', *([str(unwinder)] if unwinder else [])], late), indent=2) + '\n'
    if not target.exists() or target.read_text() != text:
        target.write_text(text)
    cfgs = subprocess.run([sysroot / 'bin/rustc', '-Zunstable-options', '--print', 'cfg', '--target', target],
                          capture_output=True, text=True, check=True).stdout.splitlines()
    found = cargo_flags.foreign_sources(sysroot / 'bin/cargo', os.getcwd(), env, cargo_args, name, cfgs)
    flags, record = cargo_flags.compose(profile, app_flags, found, declined=declined)
    cargo_flags.check_environment(env, name, sysroot_contract.PROFILES)
    cflags = [f'--sysroot={sdk}', '-fno-pic'] + (['-mcmodel=large'] if base.get('code-model') == 'large' else [])
    tools = cargo_flags.c_tools(name, cc=cc, ar=ar, cflags=' '.join(cflags))
    env = {**tools, **cargo_flags.clean(env), 'CARGO_ENCODED_RUSTFLAGS': cargo_flags.encode(flags),
           'RUSTC': str(sysroot / 'bin/rustc'), 'PATH': str(sysroot / 'bin') + os.pathsep + env.get('PATH', ''),
           'AROS_GCC': str(cc), 'AROS_AR': str(ar), 'AROS_SDK': str(sdk)}
    verb, *rest = cargo_args
    command = [sysroot / 'bin/cargo', verb, f'-Zbuild-std=std,panic_{panic}', '-Zjson-target-spec', '--target', target, *rest]
    return command, env, record


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('profile')
    p.add_argument('--toolchain')
    for name in ('cc', 'ar', 'sdk', 'out', 'nm', 'check', 'unwinder'):
        p.add_argument('--' + name, type=lambda s: Path(s).absolute())
    p.add_argument('--flag', action='append', default=[], help='one rustc argument of the application, in order')
    p.add_argument('--decline', action='append', default=[], metavar='SOURCE=REASON')
    p.add_argument('--panic', choices=('abort', 'unwind'), default='abort')
    argv = sys.argv[1:]
    split = argv.index('--') if '--' in argv else len(argv)
    a = p.parse_args(argv[:split])
    a.cargo = argv[split + 1:]
    try:
        if a.check:
            if not a.nm:
                p.error('--check needs --nm')
            paths = sysroot_contract.PROFILES.get(a.profile)
            if paths is None:
                p.error(f'no path profile for {a.profile}')
            cargo_flags.require_link(cargo_flags.PROFILES[paths], a.nm, a.check)
            print(f'{a.check}: {a.profile}, path profile {paths}')
            return
        if not (a.toolchain and a.cc and a.sdk and a.out and a.cargo):
            p.error('--toolchain, --cc, --sdk, --out and a cargo command are required')
        ar = a.ar or a.cc.with_name(a.cc.name.replace('clang', 'gcc').replace('gcc', 'ar'))
        command, env, record = prepare(a.profile, sysroot_of(a.toolchain), a.cc, ar, a.sdk, a.out, a.flag, a.cargo,
                                       dict(d.split('=', 1) for d in a.decline), panic=a.panic,
                                       unwinder=a.unwinder)
    except cargo_flags.Refused as error:
        sys.exit(f'aros-cargo: {error}')
    (a.out / 'flags.json').write_text(json.dumps(record, indent=2) + '\n')
    sys.exit(subprocess.run(command, env=env).returncode)


if __name__ == '__main__':
    main()
