# Terminal output (`carvex scan`)

All terminal output comes from `src/ui/`; the engine never prints (a clippy
deny and a `scripts/gate.sh` step enforce it). Nothing here changes what is
carved, the report files or the exit status (D-126).

## Layout

```
banner                 logo, version, tagline, disclaimer   (terminal only)
-- Run configuration   aligned key/value block (first row: Version)
[HH:MM:SS] [*] ...     log lines (UTC clock)
| Scanning ...         ONE status line, redrawn in place     (terminal only)
[+] JPEG  0x... (n)    one finding per carved file
-- Results             table by type, then the legend
-- Summary             status, elapsed, scanned, recovered, output
[*] ending @ HH:MM:SS UTC /date/
```

* **Findings** start with `[+] ` in column 0, carry no timestamp and appear
  once per file in the report at every verbosity (also with `-q`), so
  `grep '^\[+\] '` works. Fields: type, offset in hex and decimal, size,
  validity class, file name. On a narrow terminal the decimal offset and the
  middle of the name are dropped; a pipe and the log file always get all of it.
* **Validity classes** stay five columns (`VERIFIED`, `STRUCT`, `SUSPECT`,
  `PARTIAL`, `REPAIRED`), not "valid/corrupt": a structurally intact file whose
  content was not decoded is `STRUCT`, and the legend says "content not checked".
* **Status line:** one line, rewritten with a carriage return and padding at
  most ten times a second, cleared before any other output and never longer
  than the width minus one. It names the phase and shows percent, bytes (or
  items), rate, ETA and a live counter: `candidates N` while scanning (headers
  found so far; files are carved after the scan) and `n/total` while carving
  and writing. Real frames (each replaces the previous one):

  ```text
  / Scanning [>          ]   0.0%  0 B/250 MiB  0 B/s  ETA --:--:--  candidates 0
  - Scanning [==>             ]  16.0%  40.0 MiB/250 MiB  393 MiB/s  ETA 00:00:01
  / Writing  50.0%  145/290  1007/s  ETA 00:00:01
  ```

  As the terminal narrows the bar shrinks and goes first, then the byte counts,
  the live counter and the rate; the ETA stays. After the first Ctrl+C the
  phase reads `(stopping)`.

## Log levels

| Tag | Colour | Meaning | Shown at |
|---|---|---|---|
| `[*]` | blue | progress and facts | default, `-v`, `-vv` |
| `[+]` | green | a step finished well (and every finding) | all levels |
| `[-]` | dim red | a candidate was rejected, with the reason | `-v`, `-vv` |
| `[!]` | yellow | evidence may be incomplete (`warning[CODE]: ...`) | all levels |
| `[ERROR]` | red | the run failed; followed by a `hint:` line | all levels |
| `[DEBUG]` | dim magenta | offsets, signature matches, error chains | `-vv`, `--debug` |

An error is one line plus a hint; `--debug` adds the cause chain and
backtraces:

```
[10:43:17] [ERROR] cannot open image '/nonexistent/x.img': No such file or directory (os error 2)
           hint: check that the path exists and is spelled correctly
```

## Options

| Flag | Default | Effect |
|---|---|---|
| `-q`, `--quiet` | off | findings, warnings and errors only (warnings stay: exit status 3 and `scripts/review_repro.py` depend on them) |
| `-v`, `--verbose` | off | `-v` also lists rejected candidates; `-vv` adds offsets and signature matches |
| `--debug` | off | like `-vv`, plus error chains and backtraces (all commands) |
| `--color auto\|always\|never` | `auto` | `auto` colours only a terminal and honours `NO_COLOR`, `CLICOLOR=0` and `TERM=dumb`; `always` overrides `NO_COLOR` (all commands) |
| `--no-color` | off | same as `--color never`, and wins over `--color` (all commands) |
| `--no-banner` | off | omit the logo, tagline and disclaimer |
| `--json` | off | NDJSON on stdout: one object per finding, then a summary object |
| `--log-file PATH` | off | append a plain-text copy (a `# CarveX v... log started ...` header, then configuration, log lines, findings, table, summary; no colour, banner or status line); an unwritable path is an error |

`--help` is grouped into **Input**, **Detection**, **Output**, **Display** and
**Misc**, with a short usage line and examples; its text feeds the README flag
table (`bench/render_docs.py`).

**Streams.** Banner, log lines, status line, tables and footer go to
**stderr**; **stdout** carries only command output (`info`, `signatures`,
`--help`) and `--json`. A closed pipe on either stream stops writing to it
silently; the scan finishes and the exit status is unchanged. A non-terminal
never gets the status line, and gets the banner and colour only with
`--color always`. A `--log-file` inside the output directory counts as content
for the "output directory is not empty" check.

**`carvex image`** (D-132) uses the same layers: an `Imaging` status line
(bytes, rate, ETA and the unreadable sectors so far, in a terminal only),
`[*]` log lines, a `Summary` block ending with `ending @ ...` and
`warning[IMAGE_UNREADABLE_RANGES]` when ranges could not be read. Its `--json`
prints the map document on stdout instead of NDJSON; it has no `-q`, `-v`,
`--no-banner` or `--log-file`.

**`--json`** lines are built from the final report (exactly its `files[]`,
free-stream and metadata results included) and printed after the scan:

```
{"event":"finding","offset":4096,"path":"00001_png_0000000000001000.png","repaired":false,"score":100,"seq":1,"sha256":"9f60...b934","size":2678,"status":"complete","type":"PNG","validity":"structural"}
{"bytes_scanned":311296,"duration_ms":6,"event":"summary","files":7,"interrupted":false,"output_dir":"rec_json"}
```

## Terminal behaviour

* **Width** is read before every redraw (console API, then `COLUMNS`, then 80).
  Tables are boxed from about 79 columns, plain from about 72, and one block
  per type below that; nothing is cut off.
* **Text from the image** (file names, paths, arguments) is escaped: control
  characters print as `\xNN`, so an image cannot drive the terminal.
* **Ctrl+C:** the first signal stops the scan cooperatively and still prints
  the partial summary (`Status: interrupted`, exit 4); the second and third
  notices are written directly from the signal thread, so the third (exit 130)
  never waits for the display.
* **Windows:** ASCII borders and spinner; `anstream` enables virtual-terminal
  processing or translates to the console API, and the status line needs only
  `\r`. The code is linted for `x86_64-pc-windows-gnu` and
  `x86_64-apple-darwin`; the Windows console path itself has not been run.
* **Time** is UTC (the standard library has no safe local-offset call).

## Logo

`src/ui/banner.rs`: six rows of 58 columns, pure ASCII, one raw string literal
per row, coloured at render time only (plain when colour is off, omitted on a
terminal narrower than 59 columns):

```
.:::..'......:..::.:..:.'..:::....:.:..':.::.....'::...::.
..:....:::.:'.:.:..:'::':....:.::.....::'.:::.:.'..''..:..
:.':.  .-----------------------------------.  '..:::..::.:
.:':.  |    C   A   R   V   E   X   //>    |  :::..:.:..:.
:'.::  '-----------------------------------'  :::':.:::..:
':'..::.::::.:::::.:'.:...::.....::'..:::.:''':'.::::.:::.
```

Chosen over two drafts: a `#` pixel wordmark over a `=====/=====` blade rule
(clear, but generic) and a noise strip cut by a diagonal blade around an
`FFD8` fragment (on theme, but no name and unreadable without colour). A
Unicode variant was rejected: telling a UTF-8 console from a legacy one on
Windows needs an unsafe Win32 call or one more dependency.

## Sample

`carvex scan demo.img -o recovered --mode raw --no-fs --color always` with the
escape sequences removed (`demo.img` is a 304 KiB image holding seven files).
On a terminal the status line is drawn between the log lines and erased again,
so it is not part of a transcript.

```text
.:::..'......:..::.:..:.'..:::....:.:..':.::.....'::...::.
..:....:::.:'.:.:..:'::':....:.::.....::'.:::.:.'..''..:..
:.':.  .-----------------------------------.  '..:::..::.:
.:':.  |    C   A   R   V   E   X   //>    |  :::..:.:..:.
:'.::  '-----------------------------------'  :::':.:::..:
':'..::.::::.:::::.:'.:...::.....::'..:::.:''':'.::::.:::.
CarveX v0.3.1  -  forensic file carving with structural validation
For authorized forensic and educational use only. Always work on a copy.

-- Run configuration ---------------------------------------
  Version    : 0.3.1
  Input      : demo.img
  Size       : 304 KiB (311296 bytes)
  Format     : raw
  Filesystem : not detected (--no-fs)
  Signatures : JPEG, PNG, PDF
  Mode       : raw
  Output     : recovered
  Threads    : 4 (auto), chunk 4.00 MiB
  Started    : 2026-12-12 10:57:48 UTC
------------------------------------------------------------
[10:57:48] [*] scanning 304 KiB in 1 extent(s)
[10:57:48] [*] scan finished: 9 header candidate(s)
[10:57:48] [*] carving 9 candidate(s)
[10:57:48] [*] writing 7 file(s)
[+] PNG   0x00001000 (4096)          2.62 KiB  structural  00001_png_0000000000001000.png
[+] PNG   0x00003000 (12288)         2.56 KiB  structural  00002_png_0000000000003000.png
[+] JPEG  0x00005000 (20480)         22.2 KiB  structural  00003_jpg_0000000000005000.jpg
[+] JPEG  0x0000c000 (49152)         22.1 KiB  partial     00004_jpg_000000000000c000.jpg
[+] PDF   0x00011000 (69632)          147 KiB  structural  00005_pdf_0000000000011000.pdf
[+] PDF   0x00037000 (225280)        67.7 KiB  structural  00006_pdf_0000000000037000.pdf
[+] PNG   0x00049000 (299008)        4.53 KiB  partial     00007_png_0000000000049000.png
-- Results -------------------------------------------------
+------+-------+----------+--------+---------+---------+----------+----------+
| TYPE | FILES | VERIFIED | STRUCT | SUSPECT | PARTIAL | REPAIRED |     SIZE |
+------+-------+----------+--------+---------+---------+----------+----------+
| JPEG |     2 |        0 |      1 |       0 |       1 |        0 | 44.3 KiB |
| PNG  |     3 |        0 |      2 |       0 |       1 |        0 | 9.70 KiB |
| PDF  |     2 |        0 |      2 |       0 |       0 |        0 |  214 KiB |
+------+-------+----------+--------+---------+---------+----------+----------+
| ALL  |     7 |        0 |      5 |       0 |       2 |        0 |  268 KiB |
+------+-------+----------+--------+---------+---------+----------+----------+
  VERIFIED = content checked | STRUCT = structure intact, content not checked
  SUSPECT  = integrity check failed | PARTIAL = salvaged prefix
  REPAIRED = repaired and revalidated
-- Summary -------------------------------------------------
  Status     : finished
  Elapsed    : 4 ms
  Scanned    : 304 KiB in 1 extent(s) [raw] at 67.8 MiB/s
  Candidates : 9 examined | 7 carved | 0 rejected
  Filtered   : nested=2
  Recovered  : 7 file(s), 268 KiB
  Output     : recovered
------------------------------------------------------------
[*] ending @ 10:57:48 UTC /2026-12-12/
```
