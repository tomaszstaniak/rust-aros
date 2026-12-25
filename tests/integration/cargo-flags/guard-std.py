#!/usr/bin/env python3
"""Let a COPY of the std sources skip the path check of std's build script.

With H_NO_BUILD_GUARD set, the check inside the crate itself is tested alone.
"""
import sys
from pathlib import Path
p = Path(sys.argv[1]) / 'std/build.rs'; t = p.read_text(); a = 'if target_os == "aros" && env::var_os("CARGO_CFG_UNIX").is_some()'
assert t.count(a) == 1, 'the sysroot has no path check; make it with tools/common-sysroot.py'
p.write_text(t.replace(a, a + ' && env::var_os("H_NO_BUILD_GUARD").is_none()'))
