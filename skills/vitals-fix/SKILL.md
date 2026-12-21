---
name: vitals-fix
description: Use when Vitals (vitals wait, vitals status, vitals list or its window) reports a job as STUCK, ASKING, TIMEOUT, ERRORS, OVER, LEFT, GHOST, CHECK or DIED, or when a background job seems hung, keeps timing out, or waits for an answer nobody can type. Says what each state means and what to do about it.
---

# Fix what Vitals found

Start with a read-only check. Confirm the job identity, latest checkpoint, expected interval and whether the counter is moving. A warning alone does not establish a failure. Respect read-only requests and obtain permission before stopping or restarting a job. Avoid duplicate runs.

## STUCK

No output, no processor and no disk for the stuck time (10 minutes unless `--stuck-after` says otherwise). The line says what it found, for example "holds a network connection that sends nothing" or "only runs `sleep 5` again and again".

- Check for a long network request, database lock or stalled pipe. Report which evidence supports the diagnosis.
- A loop that only waits for something that will not come: check what it waits for (a file, a port, another job) before you run it again.
- If it rests deliberately, check its next expected update. The user can set the expected interval with `I` on that job or use a longer `--stuck-after`.

## ASKING

It printed a question (`[y/N]`, `Password:`, `Press Enter`, an editor) and waits. A background job has no keyboard: nobody will ever answer. Stop it and run it again without the question: `--yes` / `-y`, `--non-interactive`, `CI=1`, `git commit -m "..."` instead of an editor, `GIT_EDITOR=true`, or the answer piped in. Ask the user for a password; never guess one.

## TIMEOUT and ERRORS

Its output keeps showing timeouts (or errors); the line has the count and the first one. A job like that often still "finishes", with work missing. Look at what fails: a service that is down, a rate limit, a timeout set too short, a wrong address. Fix that first; waiting longer does not help.

## OVER

It ran past the time limit someone gave it. Stop it, or give it more time: `vitals limit <job> 4h`.

## LEFT

The subagent that started it has finished, but the job still runs and nobody will read its result. Stop it if nothing needs it. If its result matters, wait on it yourself with `vitals wait <job>`.

## GHOST

The agent still counts it as running, but no program runs it. There is nothing to stop. Treat it as gone, and start it again if its result is needed.

## CHECK

Exit code 0, but on the way it had timeouts, errors or a question nobody answered. Some of its work may be missing: check the results before you call it a success, and tell the user what you found.

## DIED

It failed; the line holds the last error. Fix that error, then run it again.

## Fine, leave it

`QUIET`, `WAIT`, `BUSY`, `SERVING`, `LIVE`: nothing to fix. Don't stop a job only because it is quiet.
