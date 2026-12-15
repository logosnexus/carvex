# Documentation style

This page records the conventions used by Lazare documentation. It applies to
the README, the pages under `docs/`, and the setup instructions that GitManual
renders.

## Audience and structure

Lazare documentation follows the [Diátaxis](https://diataxis.fr/) model:

- **Tutorials** teach a first successful task (for example
  [`QUICKSTART.md`](QUICKSTART.md)).
- **How-to guides** solve a specific problem (installation, CFReDS, terminal
  output, performance measurement).
- **Reference** describes the system accurately (command options, report
  schema, architecture).
- **Explanation** provides context and rationale (technical report, decisions,
  benchmark protocol, validation evidence).

A page should have one primary purpose. If a page starts mixing a tutorial with
reference material, split it or link to the reference page.

## Writing rules

1. **Lead with the task.** The first screen should answer "what can I do with
   this?" and "how do I start?" before background or caveats.
2. **Prefer the concrete.** Give commands, file names, flags and expected
   output. Avoid adjectives that cannot be checked.
3. **Keep commands copyable.** Use fenced blocks with the correct language.
   Do not split a command across prose or insert shell prompts that make
   copy-paste ambiguous.
4. **Wrap new or edited prose at roughly 80 columns.** Tables and code blocks
   are exempt; older paragraphs may keep their original wrapping.
5. **Define abbreviations on first use.** Expand E01, FAT, NTFS, MBR, GPT and
   similar terms when the audience may not know them.
6. **Use sentence case for new headings.** Existing headings with established
   names may keep their capitalization.

## Evidence and numbers

Every quantitative claim must be reproducible or cite its source.

- Benchmark figures come from the frozen results under `bench/results/` or the
  generated report. Do not introduce a number that cannot be traced to those
  results.
- Performance claims cite the protocol and the measured scenario. Absolute
  seconds are not a general speed claim.
- Validation claims cite the command, fixture and artefact under
  `bench/results/` or `docs/VALIDATION.md`.
- If a result is from a development profile, say so. Do not promote it to the
  official benchmark.
- Preserve frozen evidence. Add a dated section for a new result instead of
  rewriting the old one.

## Generated blocks

Two blocks are generated and checked by gate G9 (`bench/render_docs.py`):

- `<!-- BEGIN GENERATED SCAN FLAG TABLE -->` … `<!-- END GENERATED SCAN FLAG TABLE -->`
  in [`USAGE.md`](USAGE.md), from `lazare scan --help`.
- `<!-- BEGIN GENERATED TEST COUNT -->` … `<!-- END GENERATED TEST COUNT -->`
  in [`CONTRIBUTING.md`](../CONTRIBUTING.md), from `cargo test -- --list`.

The README itself has no generated blocks; it links to these pages.

Never edit their contents by hand. After changing the CLI help or the test
suite, regenerate and check them:

```bash
python3 bench/render_docs.py --write --lazare target/release/lazare
python3 bench/render_docs.py --check --lazare target/release/lazare
```

## Links

- Use **relative links** for files in this repository, so the documentation
  works on GitHub, GitManual and a local checkout.
- Use **absolute URLs** for external specifications, tools and datasets.
- Link to a heading anchor when the reader needs a specific section, and verify
  that the anchor exists after renaming a heading.
- Keep the canonical source link (<https://github.com/logosnexus/carvex>) in
  pages that describe installation or provenance.

## Safety and legal wording

Forensic documentation must not imply a guarantee that a recovery is complete
or authentic. State the read-only behavior, the need for a verified copy, the
difference between `complete` and `validity=verified`, and the limits of the
validation performed. Do not remove a caveat to make a result look stronger.

## Review checklist

- [ ] The page has one clear purpose and a descriptive title.
- [ ] Commands are copyable and include the binary name used in context.
- [ ] Every number has a source or a reproduction command.
- [ ] Generated blocks are unchanged by hand.
- [ ] Relative links resolve from the page's directory.
- [ ] External links are absolute and still relevant.
- [ ] Safety and validation caveats are preserved.
- [ ] The change passes `python3 bench/render_docs.py --check` and the repository
      gate.

## References

- [Diátaxis](https://diataxis.fr/) — the tutorial/how-to/reference/explanation
  documentation model.
- [Standard Readme](https://github.com/RichardLitt/standard-readme) — the
  conventional README sections and badge layout used at the top of this
  repository.
- [GitManual](https://gitmanual.com/logosnexus/carvex) — the rendered
  installation manual built from this repository's README and setup documents.
- [Keep a Changelog](https://keepachangelog.com/) — the release-history format
  used by [`CHANGELOG.md`](../CHANGELOG.md).
