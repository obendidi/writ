"""Print the `run:` script of one step of integrations/github-action/action.yml (stdlib only).
Usage: python3 -I step.py <action.yml> <step name>"""
import sys

lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
start = next(i for i, l in enumerate(lines) if l.strip() == "- name: " + sys.argv[2])
run = next(i for i in range(start, len(lines)) if lines[i].strip() == "run: |")
indent = len(lines[run + 1]) - len(lines[run + 1].lstrip())
out = []
for l in lines[run + 1:]:
    if l.strip() and len(l) - len(l.lstrip()) < indent:
        break
    out.append(l[indent:])
print("\n".join(out))
