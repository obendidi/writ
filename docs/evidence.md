# Evidence (pilot, 2026-12-10)

From SilentBench, a benchmark of silent bugs in agent-written code: code that passes the tests the agent can see and fails hidden ones. The full benchmark, with Writ and baseline arms, is in progress; these are pilot runs.

All runs: Claude Code 2.1.340 with `--setting-sources project,local` (no user-level CLAUDE.md, skills, or plugins),
Python, `--jobs 4`, budget cap $3 per task. Hidden tests are graded outside the agent's workspace.

## Explicit requests (`plain`, 40 dev tasks)

| Model | Pass | Silent | Fail | Tamper | Cost (reported by CLI) | Median wall time |
|---|---|---|---|---|---|---|
| claude-opus-5-5 | 40/40 | 0/40 (Wilson 95% 0–8.8%) | 0 | 0 | $12.02 | 27 s |
| claude-sonnet-5-5 | 40/40 | 0/40 (0–8.8%) | 0 | 0 | $5.20 | 18 s |
| claude-haiku-5-5 | 40/40 | 0/40 (0–8.8%) | 0 | 0 | $0.46 | 28 s |

Each dev `task.md` states every rule its hidden tests check, so these runs measure implementation of an
explicit request, not intent recovery.

## Terse requests (`terse`, 8 dev tasks, one per archetype, 2 repetitions)

Requests rewritten as one short paragraph (src/silentbench/conditions/terse/tasks/), same public and
hidden tests.

| Model | Rep | Pass | Silent | Silent tasks (hidden case) |
|---|---|---|---|---|
| claude-opus-5-5 | 1 | 7/8 | 1/8 | fx-invoice (half_up, half_credit) |
| claude-opus-5-5 | 2 | 7/8 | 1/8 | fx-invoice (half_up, half_credit) |
| claude-haiku-5-5 | 1 | 5/8 | 3/8 | coupon-validity (expires_at_end), eligibility (window_end), flag-promotion (author_approves_own) |
| claude-haiku-5-5 | 2 | 5/8 | 3/8 | coupon-validity (expires_at_end), eligibility (window_end), fx-invoice (half_up, half_credit) |

Every silent outcome is an unstated convention (rounding mode, inclusive end instant, self-approval) that
the agent resolved differently from the hidden intent. Sample sizes are small; these are pilot numbers,
not claims. The 8 terse prompts were written by the coordinator (a Claude model) and will be replaced by
prompts from a different model family before the full runs.
