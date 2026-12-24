# Published reports

This branch is written by CI only; don't push to it by hand. It holds the
latest reports of `main`, which the Observatory reads:

- `cli.size.json`: byte and gzip size of the release `comline` binary, built on
  x86_64 Linux.
- `cli-targets.size.json`: the same of the binary each release target ships.
- `cli.coverage.json`: line and function coverage per crate.
- `cli.compile.json`: a clean release build's seconds per crate.
- `cli-no-wasm.compile.json`: the same without the `gen-wasm` feature, built
  right after it on the same machine.

`cli-targets.size.json` comes from `.github/workflows/release.yml`, once a week;
the others from `.github/workflows/reports.yml` on every push to `main`. The
formats are in langsframew's `docs/reference/DATA.md` (`size`, `coverage`,
`compile`). Each report names the `main` commit it measured. Every publish is
one commit here, so `git log -- cli.size.json` is the series.
