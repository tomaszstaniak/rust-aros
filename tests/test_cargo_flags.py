"""tools/cargo_flags.py without a toolchain or SDK. The checks that need them
are in tests/integration/cargo-flags."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('cargo_flags', ROOT / 'tools/cargo_flags.py')
cf = importlib.util.module_from_spec(spec)
sys.modules['cargo_flags'] = cf
spec.loader.exec_module(cf)
UNIX, DOS = cf.PROFILES['unix'], cf.PROFILES['dos']
STEM = 'x86_64-v1-pc'
CFGS = ['target_os="aros"', 'target_arch="x86_64"', 'target_abi="abiv1"', 'unix', 'panic="abort"']


class Compose(unittest.TestCase):
    def test_order_and_repeats_are_kept(self):
        app = ['--remap-path-prefix=/a=/b', '-Copt-level=1', '--remap-path-prefix=/a=/c', '-Copt-level=1']
        flags, record = cf.compose(DOS, app, {'env RUSTFLAGS': ['--cfg', 'x y']}, ['env RUSTFLAGS'])
        self.assertEqual(flags, DOS.rustflags + app + ['--cfg', 'x y'])
        self.assertEqual([e['origin'] for e in record['flags']], ['profile'] * 4 + ['app'] * 4 + ['env RUSTFLAGS'] * 2)
        self.assertEqual(cf.encode(flags).split(cf.SEP), flags)

    def test_only_the_profile_sets_its_flags(self):
        for flags in (['--cfg', 'aros_paths="dos"'], ['--cfg=aros_paths="unix"'], ['--check-cfg', 'cfg(aros_paths)'],
                      ['-Clink-arg=-nix'], ['-C', 'link-arg=-nix'], ['-C', 'link_arg=-nix'], ['--codegen', 'link-args=-L/x -nix'],
                      ['--codegen=link-arg=-nix'], ['-Zpre-link-args=a.o -nix'], ['-Z', 'pre_link_arg=-nix'],
                      ['-Clinker=ld'], ['-C', 'linker=/x y/ld'], ['--codegen', 'linker=ld'], ['--codegen=linker=ld'],
                      ['-Clinker-flavor=ld'], ['-Clinker_flavor=ld'], ['@more-flags.txt']):
            with self.subTest(flags), self.assertRaises(cf.Refused):
                cf.compose(UNIX, flags)
            with self.subTest(flags, imported=True), self.assertRaises(cf.Refused):
                cf.compose(UNIX, [], {'env RUSTFLAGS': flags}, ['env RUSTFLAGS'])

    def test_similar_flags_pass(self):
        for flags in (['--cfg', 'my_aros_paths_x'], ['-Clink-arg=-L/opt/x-nix'], ['--remap-path-prefix=/a-nix=/b'],
                      ['-Clink-arg=-specs=/a b/nix.specs'], ['-Clinker-plugin-lto'], ['-Cpanic=abort'], ['--cfg', 'linker="x"'],
                      ['-Clink-arg=linker=x']):
            with self.subTest(flags):
                self.assertEqual(cf.compose(UNIX, flags)[0], UNIX.rustflags + flags)

    def test_sources_are_imported_declined_or_refused(self):
        found = {'env RUSTFLAGS': ['-g'], 'config build.rustflags': ['-O']}
        with self.assertRaisesRegex(cf.Refused, 'config build.rustflags'):
            cf.compose(UNIX, [], found, ['env RUSTFLAGS'])
        flags, record = cf.compose(UNIX, [], found, ['env RUSTFLAGS'], {'config build.rustflags': 'host only', 'absent': 'x'})
        self.assertEqual(flags, UNIX.rustflags + ['-g'])
        self.assertEqual(record['declined'], {'config build.rustflags': {'reason': 'host only', 'flags': ['-O']}})
        with self.assertRaises(cf.Refused):
            cf.compose(UNIX, [], found, list(found), {'env RUSTFLAGS': 'x'})

    def test_arguments_that_cannot_be_encoded(self):
        for bad in ('', 'a\x1fb'):
            with self.assertRaises(cf.Refused):
                cf.compose(UNIX, [bad])


class Sources(unittest.TestCase):
    def cargo(self, config, status=0):
        """A stand-in for cargo that prints a configuration and keeps its arguments."""
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)
        tool = self.dir / 'cargo'
        tool.write_text(f'#!{sys.executable}\nimport json, os, sys\n'
                        f'open({str(self.dir / "seen")!r}, "w").write(json.dumps([sys.argv[1:], dict(os.environ)]))\n'
                        f'print({json.dumps(json.dumps(config))})\nsys.exit({status})\n')
        tool.chmod(0o755)
        return tool

    def find(self, config=None, env=None, args=(), **kw):
        tool = self.cargo(config or {})
        return cf.foreign_sources(tool, self.dir, env or {}, args, STEM, CFGS, **kw)

    def test_config_argument_in_both_spellings(self):
        self.assertEqual(cf.cargo_configs(['build', '--config', 'a=1', '--config=b="x=y"', '--', '--config', 'c=1']), ['a=1', 'b="x=y"'])
        self.find(args=['--config=build.rustflags=["-g"]', '--config', 'file.toml'])
        seen, _ = json.loads((self.dir / 'seen').read_text())
        self.assertEqual(seen[-4:], ['--config', 'build.rustflags=["-g"]', '--config', 'file.toml'])

    def test_environment(self):
        env = {'RUSTFLAGS': '--cfg a', 'CARGO_ENCODED_RUSTFLAGS': '--cfg\x1fb c', 'CARGO_BUILD_RUSTFLAGS': '',
               'CARGO_TARGET_X86_64_V1_PC_RUSTFLAGS': '-g', 'CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS': '-O'}
        skipped = []
        self.assertEqual(self.find(env=env, skipped=skipped), {
            'env RUSTFLAGS': ['--cfg', 'a'], 'env CARGO_ENCODED_RUSTFLAGS': ['--cfg', 'b c'], 'env CARGO_BUILD_RUSTFLAGS': [],
            'env CARGO_TARGET_X86_64_V1_PC_RUSTFLAGS': ['-g']})
        self.assertEqual(skipped, ['env CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS'])
        _, seen = json.loads((self.dir / 'seen').read_text())
        self.assertFalse([k for k in seen if 'RUSTFLAGS' in k])
        self.assertEqual(cf.clean({**env, 'CC_x': 'c'}), {'CC_x': 'c'})

    def test_target_entries_that_apply(self):
        flags = {'rustflags': ['-g']}
        for name, applies in ((STEM, True), ('wasm32-unknown-unknown', False), ('cfg(all())', True), ('cfg(any())', False), ('cfg(unix)', True),
                              ('cfg(windows)', False), ('cfg(target_os = "aros")', True), ('cfg(not(target_os = "aros"))', False),
                              ('cfg(all(target_arch = "x86_64", any(windows, target_abi="abiv1",)))', True),
                              ('cfg(all(target_os = "linux", unix))', False)):
            with self.subTest(name):
                skipped = []
                found = self.find({'target': {name: flags}}, skipped=skipped)
                self.assertEqual(found, {f'config target.{name}.rustflags': ['-g']} if applies else {})
                self.assertEqual(skipped, [] if applies else [f'config target.{name}.rustflags'])

    def test_build_and_profile_entries(self):
        found = self.find({'build': {'rustflags': '-g -O'}, 'profile': {'release': {'rustflags': ['-g']}, 'dev': {'debug': 1}}})
        self.assertEqual(found, {'config build.rustflags': ['-g', '-O'], 'config profile.release.rustflags': ['-g']})

    def test_a_second_linker_is_refused(self):
        with self.assertRaises(cf.Refused):
            self.find({'target': {STEM: {'linker': 'ld'}}})
        with self.assertRaises(cf.Refused):
            self.find({'target': {'cfg(unix)': {'linker': 'ld'}}})
        with self.assertRaises(cf.Refused):
            self.find(env={'CARGO_TARGET_X86_64_V1_PC_LINKER': 'ld'})
        self.assertEqual(self.find({'target': {'wasm32-wasip1': {'linker': 'ld'}}}), {})

    def test_an_unreadable_configuration_stops(self):
        with self.assertRaises(cf.Refused):
            cf.foreign_sources(self.cargo({}, 101), self.dir, {}, (), STEM, CFGS)


class CTools(unittest.TestCase):
    def test_names_follow_the_stem(self):
        self.assertEqual(cf.c_tools('x86_64-v1-pc-dos', cc='/g cc', cxx='g++', ar='ar', cflags='-DA', cxxflags='-DB'),
                         {'CC_x86_64_v1_pc_dos': '/g cc', 'CXX_x86_64_v1_pc_dos': 'g++', 'AR_x86_64_v1_pc_dos': 'ar',
                          'CFLAGS_x86_64_v1_pc_dos': '-DA', 'CXXFLAGS_x86_64_v1_pc_dos': '-DB'})

    def test_names_for_another_aros_target_stop(self):
        for tool in cf.C_TOOLS:
            for other in ('x86_64_v1_pc', 'x86_64-v1-pc', 'x86_64_aros', 'aarch64-unknown-aros', 'aarch64_v1_raspi_unix'):
                with self.subTest(tool=tool, other=other), self.assertRaises(cf.Refused):
                    cf.check_environment({f'{tool}_{other}': 'x'}, 'x86_64-v1-pc-dos')

    def test_own_and_unrelated_names_pass(self):
        cf.check_environment({'CC_x86_64_v1_pc_dos': 'x', 'CC': 'x', 'HOST_CC': 'x', 'CFLAGS_aarch64_apple_darwin': 'x', 'AROS_GCC': 'x'}, 'x86_64-v1-pc-dos')

    def test_two_spellings_must_agree(self):
        cf.check_environment({'CFLAGS_x86_64-v1-pc': 'a', 'CFLAGS_x86_64_v1_pc': 'a'}, STEM)
        with self.assertRaises(cf.Refused):
            cf.check_environment({'CFLAGS_x86_64-v1-pc': 'a', 'CFLAGS_x86_64_v1_pc': 'b'}, STEM)


class TargetSpec(unittest.TestCase):
    def test_site_values_join_the_file(self):
        base = {'pre-link-args': {'gnu-cc': ['-nix']}, 'linker': 'x'}
        spec = cf.target_spec(base, UNIX, '/a b/gcc', ['--sysroot=/s d'], ['-lpthread'])
        self.assertEqual(spec, {'pre-link-args': {'gnu-cc': ['--sysroot=/s d', '-nix']}, 'late-link-args': {'gnu-cc': ['-lpthread']}, 'linker': '/a b/gcc'})
        self.assertEqual(base['pre-link-args']['gnu-cc'], ['-nix'])

    def test_no_empty_argument_list(self):
        for base in ({}, {'pre-link-args': {'gnu-cc': []}}):
            self.assertEqual(cf.target_spec(base, DOS, 'gcc'), {'linker': 'gcc'})

    def test_contradictions(self):
        for base, profile, site in ((['-nix'], DOS, []), ([], UNIX, []), ([], DOS, ['-nix']), (['-nix'], UNIX, ['-nix'])):
            with self.assertRaises(cf.Refused):
                cf.target_spec({'pre-link-args': {'gnu-cc': base}}, profile, 'gcc', site)


class Link(unittest.TestCase):
    START = '0 T __startup_entry\n'

    def nm(self, text, status=0):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        tool = Path(directory.name) / 'nm'
        tool.write_text(f'#!/bin/sh\ncat <<"X"\n{text}\nX\nexit {status}\n')
        tool.chmod(0o755)
        return tool

    def test_states(self):
        for text, status, want in ((self.START + '1 T __nixmain\n2 D __main_function_ptr', 0, 'nix'),
                                   (self.START + '2 V __main_function_ptr', 0, 'no-nix'),
                                   (self.START + '1 T __nixmain\n2 D __main_function_ptr\n3 R __aros_std_paths_unix', 0, 'nix'),
                                   (self.START + '2 V __main_function_ptr\n3 R __aros_std_paths_dos', 0, 'no-nix'),
                                   (self.START + '1 T __nixmain\n2 D __main_function_ptr\n3 R __aros_std_paths_dos', 0, 'mixed'),
                                   (self.START + '2 V __main_function_ptr\n3 R __aros_std_paths_unix', 0, 'mixed'),
                                   (self.START + '2 D __main_function_ptr', 0, 'undetermined'),
                                   (self.START + '1 T __nixmain\n2 V __main_function_ptr', 0, 'undetermined'),
                                   ('1 T __nixmain', 0, 'undetermined'), ('', 0, 'undetermined'), ('', 1, 'undetermined')):
            with self.subTest(text):
                nm = self.nm(text, status)
                state, reason = cf.link_state(nm, 'x')
                self.assertEqual(state, want)
                self.assertEqual(bool(reason), want in ('undetermined', 'mixed'))
                for profile, right in ((UNIX, 'nix'), (DOS, 'no-nix')):
                    if want == right:
                        self.assertEqual(cf.require_link(profile, nm, 'x'), 'pass')
                    else:
                        with self.assertRaises(cf.Refused):
                            cf.require_link(profile, nm, 'x')
                if want == 'undetermined':
                    self.assertEqual(cf.require_link(UNIX, nm, 'x', release=False), 'undetermined')


if __name__ == '__main__':
    unittest.main()
