"""Explicit native panic profiles shared by WAT and acceptance builds."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tools'))
import cargo_flags

def native_options(repo, profile, environ, remap=(), target_json=None):
    if profile not in ('abort', 'unwind'):
        raise ValueError('panic profile must be abort or unwind')
    overrides = [name for name in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS',
                                   'CARGO_TARGET_X86_64_AROS_RUSTFLAGS', 'CARGO_PROFILE_RELEASE_PANIC')
                 if environ.get(name)]
    if overrides:
        raise ValueError('clear ambient ' + ', '.join(overrides) + ' before selecting a native profile')
    # setup.sh writes a no_std target file, which says nothing of path names.
    # std needs the path profile and the start-up code that goes with it.
    paths = 'unix'
    if target_json:
        before = json.loads(Path(target_json).read_text()).get('pre-link-args', {}).get('gnu-cc', [])
        paths = 'unix' if '-nix' in before else 'dos'
    flags = [*cargo_flags.PROFILES[paths].rustflags, '-Cpanic=' + profile]
    if not target_json:
        flags.append('-Clink-arg=-nix')
    if profile == 'unwind':
        flags.append('-Cforce-unwind-tables=yes')
    # Host directories named in panic locations and debug info, rewritten so a
    # delivered binary carries no host path.
    flags += ['--remap-path-prefix=%s=%s' % pair for pair in remap]
    return ['--target', str(target_json or repo / 'x86_64-aros.json'),
            '-Zbuild-std=std,panic_' + profile, '-Zjson-target-spec',
            '--config', 'build.rustflags=' + json.dumps(flags)]
