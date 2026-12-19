# A job that keeps timing out and tries again for ever. 10.255.255.1 is an
# address that never answers, so every call is a real timeout.
n=0
while true; do
  n=$((n + 1))
  echo "fetching page $n"
  curl -sS --max-time 2 http://10.255.255.1/ -o /dev/null 2>&1 || echo "retrying in 3s (attempt $n)"
  sleep 3
done
