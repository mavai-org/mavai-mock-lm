# Mock language-model configuration for the judged conformance cases

`judged.yaml` configures the family's mock language-model server, `mavai-mock-lm`, for every framework's tests of judged criteria. It is written to the configuration format `mavai-mock-lm/1` and validated here against `schema/mavai-mock-lm-1.schema.json` by `scripts/validate_formats.R`, with no server involved. **It names a format version, not a release of the server**: each framework pins the server version it tests with.

No test that uses this file calls a real language model. The server listens on localhost only and answers only the `mock/` models a file declares.

The corpus under `corpus/` covers what a reader refuses or accepts at load. What happens at run time (the request a judge is sent, undecided trials, retry, budgets, the duration rule) is each reader's own test, run against the server with this file.

## The models

Services under test:

| Model | For |
|---|---|
| `mock/echo` | A service whose requests are read back from the server's request record: the request a service receives never contains a rubric. |
| `mock/advice`, `mock/advice-json`, `mock/guarded` | The services of `corpus/valid/services-judges.yaml`, with answers that depend on the input, so that some trials pass and some fail. |
| `mock/service-metered` | Exact token counts, for a service's token budget and the token ledger. |
| `mock/service-rate-limited` | A 429 on calls 1 and 3: a failed sample with the cause `rate-limited` when the service declares no retry, and a retried call when it does. |

Judges that behave:

| Model | For |
|---|---|
| `mock/judge-a` | Four judges on one model, told apart by their instruction: the author's `safe-advice` and `plain-language`, and the stock `answers-the-question` and `refused`. Its verdicts follow the response it is shown. |
| `mock/judge-b` | The stock `equivalent` judge, on a second model. |
| `mock/judge-metered` | Exact token counts, for a judge's own budget. |

Judges that leave trials undecided:

| Model | For |
|---|---|
| `mock/judge-noisy` | A seeded mix of pass, fail, `cannot-judge` and an answer that is not JSON. The same seed and requests give the same mix on every run. |
| `mock/judge-cannot` | `cannot-judge` on every trial: a criterion decided both ways. |
| `mock/judge-unusable` | An answer that does not fit `mavai-judgement/1`: undecided, and never retried. |

Judges whose requests fail:

| Model | For |
|---|---|
| `mock/judge-rate-limited-twice` | Calls 1 and 2 answer 429. With a declared retry of three attempts every judgement arrives; with none, the first trials are undelivered. |
| `mock/judge-always-rate-limited` | Retries run out on every trial: each is undecided with the cause `judge-undelivered`, and the run continues. |
| `mock/judge-server-error-once` | One 503: a failed delivery, retried if declared. |
| `mock/judge-bad-request-first` | A 400 on the judge's first request of the run: the run stops as a defect. |
| `mock/judge-bad-request-later` | A 400 on the third request: that one trial is undecided, with no retry, and the run continues. |
| `mock/judge-unauthorised` | A 401: the run stops as a defect whenever it occurs. |
| `mock/judge-slow` | Every answer 300 ms late: the judge's time is outside the service's recorded duration. |
| `mock/judge-hangs-once` | One request never answered: the judge's `deadline-ms` makes it an undelivered judgement. |

A reader's test declares its own services file naming these models; `corpus/valid/services-judges.yaml` names the first group and the judges that behave.
