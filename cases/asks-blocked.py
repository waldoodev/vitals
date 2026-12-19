"""A question that blocks for ever, the way issue #79175 did: the program
reads an input that never sends anything and never closes.

Claude Code on Windows now closes a background job's input right away, so
`input()` fails at once instead (see asks.py). Other agents, and older
setups, still hand over an input that stays open. This script holds such
an input itself, so the hang happens everywhere.
"""
import os
import sys

print("found 1,204 rows older than a year", flush=True)
sys.stdout.write("Delete them too? [y/N] ")
sys.stdout.flush()
read_end, write_end = os.pipe()  # nothing is ever written to it
answer = os.read(read_end, 1)
print("answer:", answer, flush=True)
