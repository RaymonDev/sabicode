"""Generates exthost-runtime/api-surface.json from the API definition
reference/vscode/src/vscode-dts/vscode.d.ts: every runtime export of the `vscode` module
(classes, enums with their values, namespaces, functions). The host exports all of them so ESM
`import { X } from 'vscode'` never fails to link; enum values come straight from the definition.

Usage: python exthost-runtime/gen_api_surface.py
"""
import json
import os
import re

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, 'reference', 'vscode', 'src', 'vscode-dts', 'vscode.d.ts')
OUT = os.path.join(ROOT, 'exthost-runtime', 'api-surface.json')

text = open(SRC, encoding='utf-8').read()
# Strip comments so doc examples don't produce bogus declarations.
text = re.sub(r'/\*.*?\*/', '', text, flags=re.S)
text = re.sub(r'//[^\n]*', '', text)

classes = sorted(set(re.findall(r'^\texport class (\w+)', text, re.M)))
namespaces = sorted(set(re.findall(r'^\texport namespace (\w+)', text, re.M)))
functions = sorted(set(re.findall(r'^\texport function (\w+)', text, re.M)))
consts = sorted(set(re.findall(r'^\texport (?:const|let) (\w+)', text, re.M)))

enums = {}
for name, body in re.findall(r'^\texport enum (\w+)\s*\{(.*?)^\t\}', text, re.M | re.S):
    values = {}
    nxt = 0
    for m in re.finditer(r'(\w+)\s*(?:=\s*(-?\d+|\'[^\']*\'|"[^"]*"))?\s*,?', body):
        key, val = m.group(1), m.group(2)
        if val is None:
            v = nxt
        elif val[0] in '\'"':
            v = val[1:-1]
        else:
            v = int(val)
        values[key] = v
        if isinstance(v, int):
            nxt = v + 1
    enums[name] = values

json.dump({'classes': classes, 'enums': enums, 'namespaces': namespaces, 'functions': functions, 'consts': consts},
          open(OUT, 'w', encoding='utf-8'), indent='\t', sort_keys=True)
print(f"{len(classes)} classes, {len(enums)} enums, {len(namespaces)} namespaces, {len(functions)} functions -> {OUT}")
