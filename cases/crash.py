"""A job that crashes halfway: a traceback and exit code 1."""
import time

for part in range(1, 6):
    print(f"loading part {part}/10", flush=True)
    time.sleep(2)
raise RuntimeError("database is locked")
