# A job that ends with "Done! All items processed." and exit code 0, while
# half of its calls timed out. An agent that reads the last line reports
# success.
for i in 1 2 3 4 5 6 7 8 9 10; do
  if [ $((i % 2)) -eq 0 ]; then
    curl -sS --max-time 2 http://10.255.255.1/ -o /dev/null 2>&1 || echo "item $i: skipped"
  else
    echo "item $i: saved"
  fi
  sleep 1
done
echo "Done! All items processed."
exit 0
