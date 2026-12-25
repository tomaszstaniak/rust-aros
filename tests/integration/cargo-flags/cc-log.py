#!/usr/bin/env python3
"""Stands for the C compiler and linker: record the argument list, then run the real one."""
import json, os, sys, uuid
REAL = 'H_REALCXX' if os.path.basename(sys.argv[0]).startswith('cxx') else 'H_REALCC'
with open(os.path.join(os.environ['H_CCLOG'], uuid.uuid4().hex), 'w') as f:
    json.dump(sys.argv[1:], f)
# Clang does not know the "abiv1" environment in cc-rs's --target; our Pi builds drop it too.
os.execv(os.environ[REAL], [os.environ[REAL], *[a for a in sys.argv[1:] if not a.startswith('--target=')]])
