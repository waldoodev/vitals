# Fine, must NOT be called stuck: a watcher that looks, then rests a while.
round=0
while true; do
  round=$((round + 1))
  echo "round $round: checking for new rows"
  sleep 2
  echo "round $round: nothing new, next look in 60s"
  sleep 60
done
