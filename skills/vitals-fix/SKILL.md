---
name: vitals-fix
description: Use when Vitals (vitals wait, vitals status, vitals list or its window) reports a job as STUCK, ASKING, TIMEOUT, ERRORS, OVER, LEFT, GHOST, CHECK or DIED, or when a background job seems hung, keeps timing out, or waits for an answer nobody can type. Says what each state means and what to do about it.
---

# Fix what Vitals found

Start with a read-only check. Confirm the job identity, latest checkpoint, expected interval and whether the counter is moving. A warning alone does not establish a failure. Respect read-only requests and obtain permission before stopping or restarting a job. Avoid duplicate runs.

## STUCK

No sign of life for the stuck time while Vitals watched (10 minutes unless `--stuck-after` says otherwise): no output, no disk, and less processor than even a script that asks a web service every few seconds uses. The line says what it found, for example "Open connection to 203.0.113.7:443. Check for a call with no timeout." or "it only runs `sleep 5` again and again".

- Check for a long network request, database lock or stalled pipe. Report which evidence supports the diagnosis.
- A loop that only waits for something that will not come: check what it waits for (a file, a port, another job) before you run it again.
- If you check its processor yourself, take the job's own program: `main_pid` in `vitals status <job> --json`. A queue or wrapper around it can be busy while the job hangs.
- If it rests deliberately, check its next expected update. The user can set the expected interval with `I` on that job or use a longer `--stuck-after`.

## ASKING

The job may be waiting for input. Inspect the original terminal and explain the decision to the user. Leave the prompt unanswered until they choose. Never bypass confirmation or ask for a password in chat. Credentials belong in the application's own secure prompt.

## TIMEOUT and ERRORS

Its output keeps showing timeouts (or errors); the line has the count and the first one. A job like that often still "finishes", with work missing. Look at what fails: a service that is down, a rate limit, a timeout set too short, a wrong address. Fix that first; waiting longer does not help.

## OVER

Report the configured time limit and elapsed time. Ask before changing the limit or stopping the job.

## LEFT

The subagent that started it has finished. Check whether another job needs its output. Use `vitals wait <job>` to wait for the worker if needed.

## GHOST

The agent counts a task as running, but Vitals cannot locate its worker. Check the process tree and latest checkpoint for detached work. Confirm the job has ended and ask before starting another run.

## CHECK

Exit code 0, but on the way it had timeouts, errors or a question nobody answered. Some of its work may be missing: check the results before you call it a success, and tell the user what you found.

## DIED

It failed; the line holds the last error. Fix that error, then run it again.

## Fine, leave it

`QUIET`, `WAIT`, `BUSY`, `SERVING`, `LIVE`: nothing to fix. Don't stop a job only because it is quiet.
