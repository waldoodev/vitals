"""A script that asks a question in the background, where nobody can answer."""
import time

print("found 1,204 rows older than a year", flush=True)
time.sleep(2)
answer = input("Delete them too? [y/N] ")
print("deleting" if answer.strip().lower() == "y" else "kept them", flush=True)
