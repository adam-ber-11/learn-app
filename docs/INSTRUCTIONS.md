# Writing courses with an LLM

`learn` courses are plain TOML files. This document is the complete brief for
an LLM asked to turn learning material (notes, a textbook chapter, a lecture,
a list of terms) into one or more high-quality course files. It is
self-contained: paste it into the chat together with the material, and the
model has everything it needs.

---

## Your task

You receive **learning material** about one topic and produce **one course
file** (TOML) for the `learn` study app. The app drives spaced repetition
(FSRS): every exercise is scheduled, graded, and re-served as memory decays.
A good course is not a quiz dump — it is a *learning path*: a few well-chosen
lessons plus exercises that build on each other, with explanations that teach
the *why*, not just the fact.

Produce **only the TOML file** (one fenced code block is fine) — no commentary
unless asked. Target **8–20 exercises** plus **1–5 lessons** for a typical
topic; scale with the material.

## The file

```toml
[course]                 # required, exactly once, first table
id = "linear-algebra-1"  # unique across ALL course files; kebab-case; no `:`
title = "Linear Algebra I"
version = 1              # int; bump on semantic content changes
tags = ["math", "vectors"]  # optional, free-form

[[lesson]]              # optional, zero or more; written BEFORE exercises
# … see "Lessons" below

[[exercise]]            # one table per exercise
# … see "Exercises" below
```

Rules that matter:

- One file = one **self-contained** course. No references to other courses.
- Exercise ids and lesson ids share **one namespace** per course: an id is
  used by at most one of the two kinds. Ids are stable across edits
  (`"la-001"`, `"la-lesson-01"`) — renaming breaks prerequisites.
- No `:` inside any id (it separates `<course>:<exercise>` storage keys).
- Text fields (`prompt`, `explanation`, `front`, `back`, lesson `body`) are
  **Markdown**: fenced code blocks and `$…$` / `$$…$$` LaTeX render in the
  app. Use them.
- `explanation` is required on every non-flashcard exercise — it is what the
  learner reads after grading, so it must teach.
- `difficulty` is an optional int 1..=5 (default 3): 1 = recall, 3 = applied,
  5 = synthesis. Spread it; don't make everything a 4.

## Exercises: the nine kinds

Common fields: `id`, `kind`, `prompt` (except flashcard), `explanation`,
`hints = ["…"]` (optional, revealed on demand, costs one rating step),
`difficulty`, `prerequisites = ["…"]` (optional; exercise **or** lesson ids
from this course), `tags`.

| `kind` | required fields | how it grades |
|---|---|---|
| `multiple_choice` | `options = [str]`, `answer = str` | exact match against one option |
| `multi_select` | `options = [str]`, `answers = [str]` | set equality (order-insensitive) |
| `true_false` | `answer = bool` | exact |
| `numeric` | `answer = float`, `tolerance` **xor** `tolerance_pct`, `unit` optional | absolute or relative tolerance |
| `fill_blank` | `prompt` with `{{blank}}` / `{{blank1}}…`, `answers`, optional `grading` | per-slot, see below |
| `free_text` | `answers = [str]`, optional `grading`, optional `multiline` | regex-first (unanchored), then normalized literal; `grading.regex = false` → literal only — see notes below |
| `order` | `items = [str]`, `answer = [str]` | `answer` is a permutation of `items`; partial credit |
| `match` | `pairs = [{ left = str, right = str }]` | per-pair fraction; partial credit |
| `flashcard` | `front`, `back` (no `prompt`) | self-graded again/hard/good/easy |

Per-kind notes — these decide whether the exercise grades *fairly*:

- **multiple_choice**: distractors must be plausible and *uniform* (same
  category, similar length) — a distractor that is obviously wrong tests
  nothing. `answer` must equal one option exactly. No two options identical.
- **multi_select**: `answers` must be a non-empty subset of `options`. State
  in the prompt how many to pick if that matters.
- **true_false**: avoid "always true" items; the statement should require a
  decision.
- **numeric**: give exactly one of `tolerance` (absolute, e.g. `0.5`) or
  `tolerance_pct` (relative percent, e.g. `5` meaning 5%) — never both,
  never neither. Put the expected unit in the prompt (and optionally in
  `unit = "km/h"`). Near-misses (≤ 2× the tolerance) are surfaced as a hint,
  not silently passed.
- **fill_blank**: one blank → `answers = ["x", "y"]` (flat list); several
  blanks → `answers = { blank1 = ["…"], blank2 = ["…"] }` keyed by the
  placeholder names. All slots must match. Grading follows the same text
  rules as `free_text` — including the `grading.regex = false`
  recommendation (slots with the same code-like or substring-trap risk).
- **free_text**: each accepted string is tried as a **regex first**, then as
  a normalized literal (whitespace collapsed, trimmed, lowercased unless
  `case_sensitive = true`) — but the literal fallback only applies when the
  string is *not* a valid regex. **In practice: set `grading = { regex =
  false }` and let every candidate compare as a plain literal** — the regex
  reading has subtle traps (below) and only pays off for deliberately
  written forgiving patterns. Write 2–8 accepted variants per blank (short
  form, long form, common misspellings you want to forgive). Set
  `grading = { normalize = true, case_sensitive = false, trim = true }`
  explicitly when you want non-defaults (e.g. case matters for codes).
  Add `multiline = false` when the expected answer is a one-liner (a term,
  a name): the app then renders a single-line field and Enter submits —
  the default multi-line field needs Ctrl/Cmd+Enter. Grading is the same
  either way.

  **Default posture: `grading = { regex = false }`.** Unless you *want*
  regex semantics, set it — then every candidate compares as a plain
  normalized literal (whitespace collapse, trim, case folding still apply)
  and every trap below disappears. The regex-first reading only pays off
  when you deliberately write forgiving patterns.

  **Warning — every candidate is a regex, even plain words.** A candidate
  that parses as a valid regex keeps its regex reading. That bites in two
  distinct ways:

  - **Unanchored substring matching.** Matching is *not* anchored to the
    whole answer: `"went"` matches any input *containing* `went` — so
    `wentss`, `wented` and `hewent` all grade correct. This is the most
    common silent bug (an exact-word answer silently accepting anything
    with the word inside it). Fix: anchor exact answers (`"^went$"`) or,
    simpler, `regex = false`.
  - **Metacharacters keep their regex meaning.** Code-like answers need
    escaping: `int a[n];` reads `[n]` as a character class (matches
    `int an;`, not the bracketed form), and `const double *const p;` reads
    ` *` as a zero-or-more-spaces quantifier (its pattern contains no `*`
    at all — the learner's star can never match).

  Edge cases to keep in mind when `regex` is on (the default):

  - **No literal fallback for valid-but-missing regexes.** `^went$` is a
    valid regex; an input of `wents` fails it and is *not* retried
    literally. The literal fallback happens only when the string does not
    parse as a regex at all (e.g. `a+c[` — dangling `[` is invalid).
  - **`.` matches any character.** `Dr. Smith` also matches `DrX Smith`;
    write `Dr\\. Smith` when the dot is literal.
  - **Normalization runs before matching.** Input whitespace is collapsed
    and ends trimmed, and (unless `case_sensitive = true`) the input is
    lowercased — so a candidate gets an implicit `(?i)` prefix and
    `[A-Z]` effectively matches lowercase too. A pattern that means
    "capital letter here" only works with `case_sensitive = true`.
  - **Quantifiers can swallow text.** `"a +"` means one or more `a`s
    (the `+` binds to `a`, not the space); `"x*"` matches *any* input at
    all (the empty string matches between any characters) — `"x+"` is the
    forgiving variant you probably meant.

  When you keep the regex reading, prefer:

  - **Anchor** exact answers: `"^went$"`, `"^int a\\[n\\];$"`.
  - **Escape** metacharacters you mean literally (TOML needs `\\` for one
    backslash): `"int a\\[n\\];"`.
  - **Write forgiving patterns deliberately** for variants:
    `"const double\\s*\\*\\s*const\\s+p;"` accepts `*const`, `* const`
    and `*const p;` alike — and nothing else.
- **order**: `items` are the pieces; `answer` is *one correct ordering* of
  exactly those pieces (a permutation — same multiset). Items must be
  distinct. The UI shuffles for display.
- **match**: `pairs` = the canonical (left, right) pairs; left sides must be
  distinct. Display shuffles lefts and rights independently; the learner
  matches. Keep pairs short (≤ 6) and unambiguous.
- **flashcard**: no `prompt`, no grading of a typed answer — the learner
  reveals `back` and self-rates. Use for pure recall load (terms, dates,
  forms). `back` carries the content; `explanation` optional but welcome.

### Hints

`hints` are short nudges, not answers ("check the sign", "the unit is
volume"). Each hint shown downgrades the rating one step, so keep them
genuine help, not a second explanation.

## Lessons (optional, recommended)

Theory the exercises assume. Never graded — the app tracks read/unread:

```toml
[[lesson]]
id = "la-lesson-01"
title = "What a vector space is"   # required, non-empty
tags = ["theory"]                  # optional
body = """
Markdown text — fenced code blocks and `$…$` LaTeX render like exercise
prompts. An empty body is legal but warns.
"""
```

Write lessons **before** the exercises (file order is reading order; lessons
and exercises may interleave, each kind keeping its own order). An exercise
may gate on a lesson: `prerequisites = ["la-lesson-01"]` — it unlocks once
the lesson is *read*. Use this when an exercise needs the theory it assumes.

A lessons-only course is valid (a "reading course"); an exercises-only course
is the default shape.

## Progression

- `prerequisites` list ids (exercises and/or lessons) that must be mastered
  (2 consecutive correct) / read before the exercise is introduced. Order
  exercises so the file reads as a path: recall → applied → synthesis.
- Gate the hard stuff: an exercise with `difficulty >= 4` and no
  prerequisites is an authoring smell — gate it.
- No cycles among exercise prerequisites.
- Prefer *fewer, better* exercises: every item earns its place by testing a
  distinct decision. Two exercises testing the same fact with different
  words is padding.

## Quality checklist (run before you finish)

The app's linter (`learn validate`) enforces — your file should violate none
of these:

**Errors**: unique course id (across files); unique exercise ids; unique
lesson ids; lesson/exercise id namespaces disjoint; no `:` in ids; every
prerequisite exists in this course; prerequisite graph acyclic;
`difficulty` 1..=5; `answer` ∈ `options`; `order.answer` a permutation of
distinct `order.items`; non-empty `match.pairs` with distinct lefts;
`numeric` tolerance xor, both > 0 and finite; per-kind fields present.

**Warnings you should also avoid**: missing `explanation` (except flashcards);
duplicate prompt texts; difficulty ≥ 4 with no prerequisites; empty lesson
body; duplicate option texts; a prerequisite listed twice; a course with
neither exercises nor lessons.

And the non-mechanical bar:

1. Every explanation teaches the *why* — "because X", not just "X".
2. Explanations of wrong answers say why the distractor fails, when one
   plausible distractor exists.
3. Numeric answers carry units in the prompt.
4. Accepted free-text answers cover the realistic variants a learner would
   type (abbreviations, symbol forms, common misspellings).
5. Text-kind exercises (`free_text`, `fill_blank`) either set
   `grading = { regex = false }` or use only candidates whose regex
   reading is intentional (anchored/escaped/forgiving patterns) — never an
   unanchored plain word that silently accepts substrings.
6. No exercise depends on information the course never gave: if a lesson or
   an earlier exercise introduces a fact a later one uses, reference it via
   `prerequisites` instead of assuming.
7. Facts come from the provided material — do not invent numbers, names or
   claims the material doesn't support. When the material is ambiguous, pick
   the reading the material itself supports and say so in the explanation.

## Output

- One `.toml` file per course; name it after the course id
  (`linear-algebra-1.toml`).
- Validate mentally against the checklist, then output the file.
- If asked to revise, keep the ids stable (progress is keyed by them) and
  change only what was asked.

## A worked mini-example

```toml
[course]
id = "photosynthesis-1"
title = "Photosynthesis Basics"
version = 1
tags = ["biology"]

[[lesson]]
id = "ps-lesson-1"
title = "Where it happens"
tags = ["theory"]
body = """
Photosynthesis happens in **chloroplasts** — organelles with their own
DNA, found mainly in leaf mesophyll cells. The overall reaction:

$$6\\,CO_2 + 6\\,H_2O \\xrightarrow{light} C_6H_{12}O_6 + 6\\,O_2$$

The *light-dependent* reactions (thylakoid membranes) convert light to ATP
and NADPH; the *Calvin cycle* (stroma) fixes $CO_2$ into sugar using them.
"""

[[exercise]]
id = "ps-001"
kind = "multiple_choice"
prompt = """
In which organelle does photosynthesis take place?
"""
options = ["Mitochondrion", "Chloroplast", "Ribosome", "Nucleus"]
answer = "Chloroplast"
explanation = """
Chloroplasts carry the pigments (chlorophyll) and the enzyme machinery
(Rubisco) for the whole process. Mitochondria run the reverse direction —
cellular respiration.
"""
difficulty = 1
prerequisites = ["ps-lesson-1"]

[[exercise]]
id = "ps-002"
kind = "fill_blank"
prompt = """
The light-dependent reactions produce {{blank1}} and {{blank2}}, which the
Calvin cycle then consumes.
"""
answers = { blank1 = ["atp", "ATP"], blank2 = ["nadph", "NADPH"] }
explanation = """
Light energy becomes chemical energy in two carriers: ATP (energy currency)
and NADPH (reducing power). Both are spent to fix $CO_2$ into sugar.
"""
hints = ["One is energy, one is reducing power."]
difficulty = 3
prerequisites = ["ps-001"]

[[exercise]]
id = "ps-003"
kind = "numeric"
prompt = """
How many $CO_2$ molecules are fixed to make one glucose molecule?
"""
answer = 6.0
tolerance = 0.0
explanation = """
Six carbons in, six carbons out: $6\\,CO_2$ per $C_6H_{12}O_6$.
"""
difficulty = 2
prerequisites = ["ps-lesson-1"]
```

Note `tolerance = 0.0`… which the linter rejects (`> 0` required) — for
exact integers use `tolerance = 0.1` or switch the kind. (Small trap, kept
on purpose: the checklist catches it before the app does.)

## Iterating

After generating, the author runs:

```sh
learn validate your-course.toml
```

Fix every error, then skim the warnings. Re-paste the file plus the linter
output into the chat for a revision round; ids stay stable so existing
progress survives.
