"""List the registry archives required by the frozen Lithra build."""

import re
import sys
import tomllib

for crate in tomllib.load(sys.stdin.buffer)['package']:
    if 'source' not in crate:
        continue
    if crate['source'] != 'registry+https://github.com/rust-lang/crates.io-index':
        sys.exit('unsupported package source')
    fields = [crate[key] for key in ('checksum', 'name', 'version')]
    if not all(re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.+-]*', f) for f in fields):
        sys.exit('invalid package metadata')
    print(*fields)
