# Feature evidence

Use `kuna catalog --engine all --search TEXT` to find an option and
`kuna catalog --option NAME --json` for its values, defaults and symptoms.
The implementation contracts live in [the phase specification](../spec/00-overview.md).

Publish a completed feature’s machine record at `records/<slug>.json`. Active
investigations and bundles cited by the code or manuals use `<slug>/record.json`.
DecBench and the project site read both layouts. When a feature is reopened,
its active record takes precedence.

Paths inside historical records refer to the checkout where the measurements
were made. Earlier bundles and their scripts are available in [the pre-cleanup tree](https://github.com/Noelo-Lab/kuna/tree/eb91b37fb200ed666ce0cc71c45a6368ba4173bb/docs/features).
