# Benchmarks

[Back to the README](../README.md#benchmarks) | [Configuration](configuration.md)

These are observations from a development machine, not a latency guarantee or a
cross-tool comparison. Measurements were collected on **7 November 2026** using
an **Apple M4 Pro (12 logical CPUs), macOS arm64**, and optimized Rust release
builds. No human editing time is included.

## Latest Haiku API Benchmark

The current release completed **10 out of 10** generation requests successfully:

| Measurement | Result |
| --- | ---: |
| Median end-to-end generation | **0.940 s** |
| Mean end-to-end generation | 0.969 s |
| Fastest / slowest request | 0.831 s / 1.148 s |
| Successful generations | **10 / 10** |

This fresh run used the Anthropic Messages API, model `claude-haiku-5-5`, a
1,172-byte synthetic staged diff, and 10 recent commit examples. Messages used
Conventional Commits, no body, and a branch-derived ticket. Each request launched
a new DiffNib process using the saved macOS Keychain credential. Credential
access was checked before the session; each timed generation still included its
own credential lookup. No API warmup calls or retries were made. All 10 results
are included, with no discarded slow successes or credential failures.

| Request | Wall time |
| --- | ---: |
| 1 | 1.148 s |
| 2 | 1.005 s |
| 3 | 0.877 s |
| 4 | 1.080 s |
| 5 | 0.852 s |
| 6 | 0.871 s |
| 7 | 0.927 s |
| 8 | 1.145 s |
| 9 | 0.952 s |
| 10 | 0.831 s |

Wall time includes process startup, Git reads, prompt preparation, Keychain
access, network/TLS, the full model response, and local validation/formatting.
It excludes human review and editor interaction. This is a small fixed synthetic
fixture, not a representative sample of every repository or commit size. API
and network latency vary; the median is an observation, not a per-request promise.

## Latest Local Overhead

A fresh offline run of the current installed release used an instant compiled
mock CLI provider: **5 warmups and 50 fresh-process measurements per case**.
These times exclude Keychain, HTTP, remote model generation, and human editing.
Each generation case used 10 recent commit examples unless otherwise noted.

| Case | Median | 95th percentile |
| --- | ---: | ---: |
| CLI startup | 4.11 ms | 6.39 ms |
| Hook preserving an explicit message | 4.21 ms | 4.90 ms |
| Generate, 1,172-byte diff, no history | 35.61 ms | 45.79 ms |
| Generate, 1,172-byte diff, 10 examples | 57.24 ms | 66.48 ms |
| Full hook, 1,172-byte diff, 10 examples | **55.92 ms** | 81.13 ms |
| Generate, 10,421-byte diff, 10 examples | 54.01 ms | 69.01 ms |
| Generate, 87,368-byte diff, 10 examples | 52.60 ms | 72.16 ms |

This run was collected separately from the live API session. Filesystem caches
were warm and each case was measured sequentially, not interleaved with the
historical version. Small differences across cases are normal timing variation.
Trace2 still recorded five Git subprocesses for history-enabled generation.

## Earlier API Measurements

The earlier three-request sessions below are retained for transparency. They
are not pooled into the latest ten-request headline above.

- Backend: Anthropic Messages API (`anthropic` provider).
- Configured model ID: `claude-haiku-5-5`.
- Credentials: saved macOS Keychain key, not a shell export.
- Input: a synthetic 1,172-byte staged diff in a disposable repository.
- Context: 10 recent commit examples from 20 synthetic fixture commits.
- Rules: Conventional Commits, subject only, and a branch-derived ticket.
- Timing: fresh-process wall time for `diffnib generate`, including local Git
  reads, prompt preparation, credential lookup, network/TLS, complete model
  response, validation, and ticket formatting.

No API warmup calls were made. Each successful generation made one request.
Fixtures contained no real project source or credentials.

| Successful request | Before config batching | After config batching |
| --- | ---: | ---: |
| 1 | 1.601 s | 7.214 s |
| 2 | 0.900 s | 1.179 s |
| 3 | 0.920 s | 1.069 s |
| **Median** | **0.920 s** | **1.179 s** |

The post-batching session also had **two failed Keychain lookups** (3.633 s and
2.606 s) before request submission. Those attempts made no API calls and are
excluded from successful-request statistics. The two replacement successes
were run outside the execution sandbox after credential access was restored.
The first 7.214-second success may also have included credential-access interaction;
it is retained rather than silently discarded.

Three successes per version, non-interleaved API sessions, credential-access
issues, and variable network/provider load prevent a reliable end-to-end speedup
claim. The post-batching median was slower in this small sample. These results
also say nothing about other models, larger live diffs, sustained throughput,
token cost, or correctness across real-world commits. A median near one second
is an observed result, not a promise that every commit completes in one second.

## Earlier Local Processing Comparison

The local comparison used an **instant compiled mock CLI provider**, not the
Anthropic API. This isolates local Git reads, prompt construction, provider-process
startup, response validation, and ticket formatting. The hook case additionally
includes message-buffer handling and writing. These timings exclude HTTP,
Keychain access, remote model generation, and editor interaction.

Each binary/case had **5 warmups and 50 timed fresh-process runs** with warm
filesystem caches. The old and new binaries ran in alternating A/B order to
reduce drift. Both used the same fixture and mock response. History-enabled
cases used 10 examples; all times below are medians.

| Case | Before batching | After batching | Time reduction |
| --- | ---: | ---: | ---: |
| CLI startup (`--version`) | 2.74 ms | 2.67 ms | No meaningful change |
| Hook preserving explicit message | 2.98 ms | 2.92 ms | No meaningful change |
| Generate, 1,172-byte diff, no history | 113.24 ms | 25.26 ms | 77.7% |
| Generate, 1,172-byte diff, 10 examples | 119.07 ms | 39.22 ms | 67.1% |
| Full hook, 1,172-byte diff, 10 examples | 147.98 ms | 43.18 ms | 70.8% |
| Generate, 10,421-byte diff, 10 examples | 134.95 ms | 42.58 ms | 68.4% |
| Generate, 87,368-byte diff, 10 examples | 130.49 ms | 43.21 ms | 66.9% |

Git's Trace2 events confirmed **19 to 5 Git invocations** for history-enabled
generation, with configuration reads reduced from **15 to 1**. Git still resolves
includes and scope precedence; DiffNib reuses the resulting config snapshot for
the rest of that process. The snapshot is loaded lazily, so explicit-message
skips remain fast.

The evidence supports a local overhead reduction of roughly 80 ms for the small
history-enabled generation case, and 105 ms for the hook case. It does not prove
Rust is faster than another implementation language: no equivalent-language
implementations were compared. Small differences between diff-size cases are
normal measurement noise, not evidence that larger patches are faster.

## Measuring Your Setup

In a disposable repository with representative staged changes, configure your
provider and model, then time generation without creating a commit:

```sh
diffnib auth status --provider anthropic
git config --local diffnib.provider anthropic
git config --local diffnib.model claude-haiku-5-5

for run in 1 2 3; do
  time diffnib generate
done
```

Each successful invocation incurs normal API usage. Check the exit status and
output: authentication or validation failures are not successful-generation
timings. Resolve Keychain prompts before collecting samples. Keep staged input,
model, history count, and message rules fixed; collect substantially more samples
before drawing conclusions about typical or tail latency.

[Recorded measurements](benchmarks.json) include all paired offline sample times,
all successful live results, and the excluded pre-request credential failures.
Machine-local paths and account identifiers have been omitted.
