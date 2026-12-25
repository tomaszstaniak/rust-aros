#!/usr/bin/env python3
"""RUSTC_WRAPPER: record each argument list exactly, then run rustc."""
import json, os, sys, uuid
a = sys.argv[1:]
if '--crate-name' in a and '___' not in a:  # ___ is Cargo's own question about the target
    with open(os.path.join(os.environ['H_LOG'], uuid.uuid4().hex), 'w') as f:
        json.dump({'crate': a[a.index('--crate-name') + 1], 'target': '--target' in a, 'args': a[1:]}, f)
os.execv(a[0], a)
