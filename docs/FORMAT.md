# Course file format (authoritative spec)

Format: **TOML**. One file = one **self-contained course**. Exercises and
lessons reference each other only *within* a course (`prerequisites`).
Parsed with `serde` into a `serde`-tagged `ExerciseKind` enum.

Text fields (`prompt`, `explanation`, `front`, `back`, hints, lesson `body`)
are **Markdown**: fenced code blocks and `$…$` / `$$…$$` LaTeX are stored
verbatim; the UI layer renders them. Graders treat them as plain strings.

## 1. `[course]` header (required, exactly once, first table)

```toml
[course]
id = "linear-algebra-1"   # unique across all course files; DB key
title = "Linear Algebra I"
version = 1               # int; bump on semantic content changes
tags = ["math", "vectors"] # optional, free-form
```

The GUI's merge flow rewrites course files with `loader::dump` — the
format's writer sibling: same shape, **normalized** output (comments and
the original layout do not survive; lesson and exercise order are
preserved).

## 2. Common exercise fields

```toml
[[exercise]]
id = "la-001"             # required, unique within course, stable across edits
kind = "multiple_choice"  # required; tagged enum (see §4)
prompt = """…"""         # required unless kind = flashcard (uses front/back)
explanation = """…"""    # required; shown after grading
hints = ["…"]            # optional; revealed on demand, costs one rating step
difficulty = 2            # optional, int 1..5 (default 3); author-declared difficulty
prerequisites = ["la-000"]  # optional; intra-course ids — exercise ids gate on
                           # mastery, lesson ids gate on the lesson being read (§3.3)
tags = ["topic"]          # optional
```

## 3. Lessons (optional reading material)

A course's **lessons** are theory/reading material: Markdown text the
learner reads before practising. They live in the same file as the
exercises, in `[[lesson]]` tables written **before** the exercises — file
order is reading order (a `[[lesson]]` and `[[exercise]]` table may be
interleaved freely; each kind keeps its own order).

```toml
[[lesson]]
id = "la-lesson-01"               # required, unique within course, stable across edits
title = "What a vector space is"  # required, non-empty
body = """
Markdown text — fenced code blocks and $…$ / $$…$$ LaTeX are stored
verbatim and rendered by the UI layer (like prompts).
"""
tags = ["theory"]                 # optional, free-form
```

| Field   | Required | Notes                                                        |
| ------- | -------- | ------------------------------------------------------------ |
| `id`    | yes      | unique within course; no `:` (key separator); disjoint from the exercise ids (§6) |
| `title` | yes      | non-empty; the heading the UIs show                          |
| `body`  | yes      | Markdown; an empty body is a *warning* — a title-only lesson is legal but odd |
| `tags`  | no       | free-form                                                    |

Lessons are **never graded**: no answer, no FSRS state, no attempt log.
The app tracks a per-lesson **read/unread** flag instead.

### 3.1 Lessons-only, exercises-only, or both

A course may carry lessons only, exercises only, or both — neither list is
required. A **lessons-only course** is a valid "reading course": exercise
sessions serve nothing from it (the Exercise tab's picker shows lesson
counts and unread badges; reading happens in the **Read** tab), and
progress stats show `0/0`. A lessons-only course validates exactly like any
other — `learn validate` has no "must contain exercises" rule.

### 3.2 Read/unread tracking

Read state lives in the **database** (`lesson_state` table), not the course
file — it is per-user progress, keyed `<course_id>:<lesson_id>`:

- **Unread** = no row exists. Marking a lesson read inserts one (stamping
  `read_at` and the lesson's content hash); marking it unread drops the
  row. The GUI's **Read** tab marks lessons read via its **Mark as read**
  button — or automatically when the reader scrolls to the end (a lesson
  that fits the panel without scrolling is already at its end). The CLI
  mirrors it: `learn lesson <course> <id> --mark-read` / `--mark-unread`.
- Reading is a **one-time fact**: editing a lesson's text does *not* mark
  it unread again. The row stores the lesson's content hash *at read time*;
  a mismatch against the current file only badges the lesson **updated** —
  the reader's button then reads "Mark as read (refresh)" and re-stamps
  the row.
- Read state **survives `learn reset`** (schedules reset, reads stay — the
  same treatment as the attempt log), travels with **JSON snapshots**
  (merge-import upserts read rows; a pre-lessons snapshot without them
  imports cleanly) and the **backup bundle** (the read rows ride in the
  database copy). Removing a course drops its read rows with the rest of
  its records; a lesson renamed away by a merge leaves an orphan row that
  the next engine start prunes.

### 3.3 Lessons as exercise prerequisites (optional)

An exercise's `prerequisites` (§2) may reference a **lesson id** instead of
an exercise id: the exercise's introduction is then gated on that lesson
being *read* — the same role a prerequisite plays for exercises, with
"read" replacing the 2-consecutive-correct mastery gate. It is optional
per exercise: courses with no lesson prerefs behave exactly as before.

```toml
[[exercise]]
id = "la-004"
kind = "multiple_choice"
# …
prerequisites = ["la-lesson-01"]  # unlocked once the lesson is read
```

Lesson ids and exercise ids share **one namespace** per course (an id may
not be used by both kinds), so a prerequisite always resolves to exactly
one content item. Prerequisite *cycles* stay exercise-only — lessons carry
no prerequisites.

## 4. Kinds and their fields

| `kind` | extra required fields | grading |
|---|---|---|
| `multiple_choice` | `options: [str]`, `answer: str` | exact match; `answer` must equal one option |
| `multi_select` | `options: [str]`, `answers: [str]` | set equality (order-insensitive); `answers` ⊆ `options`, non-empty |
| `true_false` | `answer: bool` | exact |
| `numeric` | `answer: float`; `tolerance` **or** `tolerance_pct` (not both); `unit` optional | `\|a−b\| ≤ tolerance` or `\|a−b\|/answer ≤ pct/100` |
| `fill_blank` | `prompt` with `{{blank}}` (single) or `{{blank1}} {{blank2}}…` (multi); `answers` = `[str]` (single blank) or `{ blankN = [str] }` (multi); optional `grading` (same as `free_text`, defaults below) | per-slot, see §5 |
| `free_text` | `answers: [str]`; optional `grading = { normalize, case_sensitive, trim, regex }` (defaults `true,false,true,true`); optional `multiline` (default `true`) | see §5 |
| `order` | `items: [str]` (shuffled for display), `answer: [str]` | `answer` must be a permutation of `items`; perfect = correct, partial → FSRS "hard" |
| `match` | `pairs: [{ left, right }]` (display shows shuffled `left`s) | per-pair correct fraction; ≥ ½ → "hard", all → correct |
| `flashcard` | `front`, `back` (no `prompt`) | self-graded: `again/hard/good/easy` maps directly to FSRS |

`free_text`'s optional `multiline` picks the answer input's *shape* — a UI
concern; grading is identical either way (normalization collapses newline
runs, §5). `true` (the default, and the shape every file written before the
field existed carries) renders a **multi-line** field: plain Enter types
newlines and Ctrl/Cmd+Enter submits. `false` renders a **single-line**
field: Enter submits directly, like every other text kind.

## 5. Text grading rules (deterministic)

`fill_blank` and `free_text` share these rules. Both kinds accept an
optional `grading` table; a file without one carries the defaults below.

For each accepted answer string, tried in order:

1. If `grading.regex = false` → **skip the regex reading entirely**: the
   candidate is compared as a normalized literal only (step 2). This is
   the escape hatch for answers whose metacharacters mean themselves
   (`int a[n];`, `a+b`) — no escaping needed.
2. Otherwise, if the string parses as a valid regex → match as regex
   (whole-string anchored implicitly? **no** — the candidate matches as a
   substring, so an unanchored `"went"` accepts `wentss`; authors write
   `^…$` when they need an exact word, or set `regex = false` for literal
   comparison).
3. Otherwise → literal comparison after normalization: collapse internal
   whitespace runs to one space, trim ends, optionally lowercase
   (`case_sensitive = false` default).
4. Any accepted string matching ⇒ correct. Multiple blanks: all must match.

Normalization (`normalize`, `case_sensitive`, `trim`) applies in both
modes — including to the literal comparison in step 1. `regex` defaults to
`true`, so files written before the field existed keep the regex-first
reading byte-for-byte (the field is hash-invisible while default, §7).

Near-miss handling lives in the *engine*, not the grader: wrong → FSRS again,
show `explanation`; second wrong attempt on the same item → engine may offer a
re-shown variant after the review.

## 6. Validation rules (what `learn validate` enforces)

Per file: unique `course.id` globally; unique exercise ids; unique lesson
ids; **non-empty** exercise and lesson ids; **lesson ids disjoint from the
exercise ids** (one namespace per course); course, exercise and lesson ids
contain no `:` (it separates the halves of the storage key
`<course_id>:<exercise_id>` / `<course_id>:<lesson_id>`); every prerequisite
exists in the same course — as an exercise *or* a lesson — and is acyclic;
`difficulty` ∈ 1..=5; per-kind fields present and well-typed;
`answer`/`answers` ⊆ `options`; `order.items` are distinct (the grader ranks
items — duplicates could never grade correct) and `order.answer` is a
permutation of `items`; `numeric` has exactly one of `tolerance`/`tolerance_pct`,
> 0 **and finite** (TOML `nan`/`inf` literals are refused at load);
`match.pairs` non-empty with unique `left`s; `flashcard` has no `prompt`
requirement. Neither list is required: a course may hold exercises only,
lessons only, or both. Warnings (not errors): duplicate `prompt`/`front`
texts, missing `explanation` (except flashcards — their `back` carries the
content), exercise with no prerequisites and difficulty ≥ 4, **empty lesson
body**, duplicate option texts, a prerequisite listed twice, **empty
course** (no exercises *and* no lessons — nothing to serve).

## 7. Staleness & versioning

The loader stores a hash of each exercise's canonical TOML. When the hash
changes on a later load: history is kept; `srs_state` rows whose *answer or
kind* changed get their schedule reset (relearn); pure text tweaks keep the
schedule. `[course].version` is **author-facing metadata**: the app stores
it (`course_meta`), carries it through dumps, snapshots and merges (a merge
keeps the base course's version), but no logic reads it and no UI displays
it — staleness and the "updated" badges are purely content-hash driven.
Bump it by hand on semantic content changes as a changelog for readers of
the course file.

Lessons hash the same way (`lesson_content_hash`). The hash stored in a
`lesson_state` row is the lesson's content *at read time* — a mismatch
against the current file badges the lesson **updated** without touching the
read state (§3.2).

The **course-level** hash (stored in `course_meta.content_hash`) is the
SHA-256 over the per-exercise **and per-lesson** hashes joined with `|`,
**sorted by id** — one recipe shared by the engine and the snapshot import,
stable regardless of the order items appear in the file.

## 8. Worked example

See [`../courses/`](../courses/) — `math.toml` (Elementary Math),
`english.toml` (Simple English Vocabulary), `logic.toml` (Logic Basics),
`theory.toml` (a lessons-only sample) and `latex.toml` (a LaTeX rendering
showcase: one lesson, heavy math): together one exercise of every kind,
lessons gating exercises via prerequisites, the lessons-only edge case and
a rendering-heavy lesson — used as the loader/validate integration-test
fixture.

## 9. Future (format headroom, not v1)

Scheduled in `ROADMAP.md` § Backlog.

- `kind = "code"`: `stub`, `tests` (run via backend), `visible_tests`.
- Optional `answer_format = "math"` hint so UIs may LaTeX-render answers.
- Optional LLM-assisted grading flag on `free_text` (v2 candidate).