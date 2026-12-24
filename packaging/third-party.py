#!/usr/bin/env python3
"""Prints the licences and notices of the libraries inside the program."""
import json, pathlib, subprocess, sys
m = json.loads(subprocess.run(['cargo', 'metadata', '--format-version', '1', '--locked', '--filter-platform', 'x86_64-unknown-linux-gnu'], capture_output=True, check=True).stdout)
print('Guest Share contains these libraries. Their licences and notices follow.\n')
texts = {}
for p in sorted(m['packages'], key=lambda p: p['name']):
    if p['name'] == 'guestshare': continue
    name = f"{p['name']} {p['version']}"
    print(f"{name}: {p['license'] or 'see below'}  {p['repository'] or ''}")
    d = pathlib.Path(p['manifest_path']).parent
    for f in sorted([*d.glob('*'), *d.glob('LICENSES/*')]):
        if f.is_file() and f.name.upper().startswith(('LICENSE', 'LICENCE', 'COPYING', 'NOTICE', 'COPYRIGHT', 'UNLICENSE')) or f.parent.name == 'LICENSES' and f.is_file():
            texts.setdefault(f.read_text(errors='replace').strip(), []).append(name)
for t, names in texts.items(): print('\n' + '=' * 78 + '\n' + ', '.join(sorted(set(names))) + '\n' + '-' * 78 + '\n' + t)
