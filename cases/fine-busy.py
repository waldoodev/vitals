"""Fine, must NOT be called stuck: hard work for 4 minutes without a word."""
import time

end = time.time() + 240
n = 0
while time.time() < end:
    n += sum(i * i for i in range(10_000))
print(f"result: {n}", flush=True)
