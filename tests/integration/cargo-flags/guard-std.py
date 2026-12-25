#!/usr/bin/env python3
"""Add the proposed compile-time guard to a COPY of the std sources."""
import sys
from pathlib import Path
std = Path(sys.argv[1]) / 'std'
p = std / 'src/lib.rs'; t = p.read_text(); a = '#[prelude_import]'
assert t.count(a) == 1
g = '''#[cfg(all(target_os = "aros", not(any(aros_paths = "unix", aros_paths = "dos"))))]
compile_error!("AROS-PATHS: no path profile");
#[cfg(all(target_os = "aros", aros_paths = "unix", aros_paths = "dos"))]
compile_error!("AROS-PATHS: two path profiles");
#[cfg(all(target_os = "aros", aros_paths = "dos"))]
#[used]
#[unsafe(no_mangle)]
static AROS_STD_PATHS_DOS: u8 = 1;
#[cfg(all(target_os = "aros", aros_paths = "unix"))]
#[used]
#[unsafe(no_mangle)]
static AROS_STD_PATHS_UNIX: u8 = 1;
'''
p.write_text(t.replace(a, g + a, 1))
p = std / 'build.rs'; t = p.read_text(); a = '    println!("cargo:rustc-check-cfg=cfg(netbsd10)");'
assert t.count(a) == 1
p.write_text(t.replace(a, '''    if target_os == "aros" && env::var_os("H_NO_BUILD_GUARD").is_none() {
        let target = env::var("TARGET").unwrap();
        let paths = env::var("CARGO_CFG_AROS_PATHS").unwrap_or_default();
        let want = if target.ends_with("-dos") { "dos" } else { "unix" };
        assert!(paths == want, "AROS-PATHS: target {target} needs {want}, flags say {paths:?}");
    }
''' + a))
