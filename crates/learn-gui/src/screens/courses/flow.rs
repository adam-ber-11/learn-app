//! The course-file management flow: toolbar "Add course" (file picker →
//! one file at a time through [`process_picked`], with name/id conflict
//! resolution and the merge preview), the file copy/reload primitives the
//! dialogs resolve into, and "Remove course". The dialogs themselves live
//! in [`super::dialogs`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;

use learn_core::hash::{content_hash, lesson_content_hash};
use learn_core::loader::{self, validate};
use learn_core::merge;
use learn_core::model::course::Course;
use learn_core::model::progress::{exercise_key, lesson_key};
use learn_core::storage::{
    AttemptRepository as _, CourseMetaRepository as _, ExclusionRepository as _,
    LessonRepository as _, SessionRepository as _, SqliteAttempts, SqliteCourseMeta,
    SqliteExclusions, SqliteLessons, SqliteSessions, SqliteSrs, SrsRepository as _,
};

use super::dialogs::{MergeDialog, RemoveDialog, RenameDialog};
use crate::app::LearnApp;
use crate::dialogs;

// ---------------------------------------------------------------------------
// Add-course name handling (pure — unit-tested at the bottom)
// ---------------------------------------------------------------------------

/// The file name a copy should get when `name` is taken in `dir`:
/// `<stem>-2.toml`, `-3`, … until free.
pub(crate) fn suggest_name(dir: &Path, name: &str) -> String {
    let stem = name.strip_suffix(".toml").unwrap_or(name);
    let mut n = 2;
    loop {
        let candidate = format!("{stem}-{n}.toml");
        if !learn_core::fs::exists(&dir.join(&candidate)) {
            return candidate;
        }
        n += 1;
    }
}

/// Why a typed file name isn't (yet) usable in the courses directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NameIssue {
    /// Empty (or whitespace only).
    Empty,
    /// Contains a path separator — a bare file name is expected.
    Separator,
    /// Already taken in the directory.
    Taken,
}

/// Live validity check for the rename dialog's entry box.
pub(crate) fn validate_new_name(dir: &Path, name: &str) -> Result<(), NameIssue> {
    let name = name.trim();
    if name.is_empty() {
        return Err(NameIssue::Empty);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(NameIssue::Separator);
    }
    if learn_core::fs::exists(&dir.join(name)) {
        return Err(NameIssue::Taken);
    }
    Ok(())
}

/// The name the copy lands under: `.toml` is appended when missing.
pub(crate) fn final_name(name: &str) -> String {
    let name = name.trim();
    if name.ends_with(".toml") {
        name.to_string()
    } else {
        format!("{name}.toml")
    }
}

/// Canonicalize, falling back to the path itself (missing files).
fn canon(p: &Path) -> PathBuf {
    learn_core::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// "N exercises · M lessons" — the content summary of a merged/replaced
/// course (the lessons half drops out when the file carries none).
fn content_summary(course: &Course) -> String {
    if course.lessons.is_empty() {
        format!("{} exercises now", course.exercises.len())
    } else {
        format!(
            "{} exercises · {} lessons now",
            course.exercises.len(),
            course.lessons.len()
        )
    }
}

/// The error-level issues of one course, as display strings.
fn validation_errors(course: &Course) -> Vec<String> {
    validate::validate_course(course)
        .into_iter()
        .filter(|i| i.level == validate::Level::Error)
        .map(|i| match &i.exercise_id {
            Some(id) => format!("exercise `{id}`: {}", i.message),
            None => i.message,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Add / remove course actions
// ---------------------------------------------------------------------------

impl LearnApp {
    /// Toolbar "Add course": file picker (multi-select) → each picked
    /// file goes through [`process_picked`], one at a time — a conflict
    /// dialog pauses the queue until the user resolves it. Native blocks
    /// the frame until the dialog closes; wasm delivers the picks through
    /// [`pending_add_courses`](LearnApp::pending_add_courses), drained by
    /// `ui()`.
    pub(crate) fn pick_and_add(&mut self) {
        let scratch = self.scratch_dir();
        // Start where the user last resolved a dialog (home before the
        // first one) — not in the app-data courses directory.
        let dir = self.dialog_dir();
        match dialogs::pick_files(&dir, &scratch) {
            dialogs::Outcome::Ready(picked) => {
                if let Some(first) = picked.first() {
                    self.remember_dialog_dir(first);
                }
                self.add_queue.extend(picked);
                self.process_queue();
            }
            dialogs::Outcome::Pending(rx) => {
                self.pending_add_courses = Some(rx);
            }
        }
    }

    /// The scratch directory picked web files are materialized into
    /// (outside `courses_dir`, so the browser-storage sync layer never
    /// sees them). Created on demand.
    pub(crate) fn scratch_dir(&self) -> PathBuf {
        let scratch = self
            .courses_dir
            .parent()
            .unwrap_or(Path::new("."))
            .join("scratch");
        learn_core::fs::create_dir_all(&scratch).ok();
        scratch
    }

    /// Work through the add queue: one file per step, stopping while a
    /// conflict dialog is open (the resolution hooks below resume it).
    pub(crate) fn process_queue(&mut self) {
        while !self.add_queue.is_empty()
            && self.rename_dialog.is_none()
            && self.merge_dialog.is_none()
        {
            let Some(next) = self.add_queue.pop_front() else {
                break;
            };
            if let Err(e) = self.process_picked(&next) {
                self.error = Some(format!("adding course: {e:#}"));
            }
        }
    }

    /// Check a picked file against the loaded courses + directory and
    /// either act on it directly or open the matching dialog:
    ///
    /// 1. it *is* a loaded course's file ⇒ reload it in place;
    /// 2. its course id is taken ⇒ merge / replace dialog;
    /// 3. it already sits in the courses dir ⇒ adopt it (no copy);
    /// 4. its file name is taken ⇒ rename dialog (live validity check);
    /// 5. otherwise copy it in.
    fn process_picked(&mut self, picked: &Path) -> anyhow::Result<()> {
        let course = loader::load_file(picked).context("loading the picked file")?;
        let errors = validation_errors(&course);
        if !errors.is_empty() {
            anyhow::bail!("{} — fix the file and pick it again", errors.join("; "));
        }

        // 1. It *is* a loaded course's file ⇒ reload it in place.
        let picked_canon = canon(picked);
        if let Some(i) = self
            .courses
            .iter()
            .position(|c| c.source.as_ref().is_some_and(|s| canon(s) == picked_canon))
        {
            let fresh = loader::load_file(&picked_canon)?;
            let title = fresh.meta.title.clone();
            self.courses[i] = fresh.clone();
            self.refresh_hashes(&fresh);
            self.invalidate_gathered();
            self.set_message(true, format!("Reloaded “{title}”."));
            return Ok(());
        }

        // 2. The course id is taken ⇒ merge / replace dialog.
        if self.courses.iter().any(|c| c.meta.id == course.meta.id) {
            let target_id = course.meta.id.clone();
            self.merge_dialog = Some(MergeDialog {
                picked: picked.to_path_buf(),
                course,
                target_id,
                strategies: HashMap::new(),
                error: None,
            });
            return Ok(());
        }

        // 3. The file already sits directly in the courses dir ⇒ adopt it
        //    (no copy).
        let in_dir = picked
            .parent()
            .map(canon)
            .is_some_and(|p| p == canon(&self.courses_dir));
        if in_dir {
            let title = course.meta.title.clone();
            self.insert_course(course);
            self.invalidate_gathered();
            self.set_message(true, format!("Added “{title}”."));
            return Ok(());
        }

        // 4. The file name is taken ⇒ rename dialog (live validity check).
        let file_name = picked.file_name().and_then(|n| n.to_str());
        if let Some(name) = file_name.filter(|n| learn_core::fs::exists(&self.courses_dir.join(n)))
        {
            let target = suggest_name(&self.courses_dir, name);
            self.rename_dialog = Some(RenameDialog {
                picked: picked.to_path_buf(),
                target,
            });
            return Ok(());
        }

        // 5. Plain copy-in.
        let name = file_name.unwrap_or("course.toml").to_owned();
        self.copy_and_add(picked, &name)
    }

    /// Copy the picked file into the courses dir under `file_name` and
    /// load the copy (its `source` then points inside the dir).
    pub(crate) fn copy_and_add(&mut self, picked: &Path, file_name: &str) -> anyhow::Result<()> {
        learn_core::fs::create_dir_all(&self.courses_dir)
            .with_context(|| format!("creating `{}`", self.courses_dir.display()))?;
        let dest = self.courses_dir.join(file_name);
        learn_core::fs::copy(picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let course = loader::load_file(&dest)?;
        let title = course.meta.title.clone();
        self.insert_course(course);
        self.invalidate_gathered();
        self.set_message(true, format!("Added “{title}”."));
        Ok(())
    }

    /// Copy the picked file over `dest` and reload whichever loaded course
    /// owned that file (its id may change — the file's content defines it).
    pub(crate) fn overwrite_and_reload(
        &mut self,
        picked: &Path,
        dest: PathBuf,
    ) -> anyhow::Result<()> {
        learn_core::fs::copy(picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let dest_canon = canon(&dest);
        match self
            .courses
            .iter()
            .position(|c| c.source.as_ref().is_some_and(|s| canon(s) == dest_canon))
        {
            Some(i) => {
                // The file's previous course is replaced — drop its hash
                // entries (the id may have changed) and keep the slot.
                let old_id = self.courses[i].meta.id.clone();
                self.courses[i] = fresh.clone();
                self.content_hashes
                    .retain(|k, _| !k.starts_with(&format!("{old_id}:")));
            }
            None => self.insert_course(fresh.clone()),
        }
        self.refresh_hashes(&fresh);
        self.invalidate_gathered();
        self.set_message(true, format!("Replaced the file of “{title}”."));
        Ok(())
    }

    /// Insert a freshly loaded course at its `load_dir` position (sorted by
    /// file name), selected for the next session.
    fn insert_course(&mut self, course: Course) {
        let file_name = |c: &Course| {
            c.source
                .as_ref()
                .and_then(|s| s.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        };
        let new_name = file_name(&course);
        let pos = match &new_name {
            Some(name) => self
                .courses
                .iter()
                .position(|c| file_name(c).as_deref() >= Some(name.as_str()))
                .unwrap_or(self.courses.len()),
            None => self.courses.len(),
        };
        self.courses.insert(pos, course.clone());
        self.selected.insert(pos, true);
        self.persist_selected();
        self.refresh_hashes(&course);
    }

    /// (Re)populate the one-shot content-hash cache for one course,
    /// dropping its previous entries (a reload may have changed the
    /// content — or even the id). Exercises *and* lessons.
    fn refresh_hashes(&mut self, course: &Course) {
        let prefix = format!("{}:", course.meta.id);
        self.content_hashes.retain(|k, _| !k.starts_with(&prefix));
        for ex in &course.exercises {
            self.content_hashes
                .insert(exercise_key(&course.meta.id, &ex.id), content_hash(ex));
        }
        for lesson in &course.lessons {
            self.content_hashes.insert(
                lesson_key(&course.meta.id, &lesson.id),
                lesson_content_hash(lesson),
            );
        }
    }

    /// Delete the picked file when it sat inside the courses dir and
    /// differs from `dest` — its content now lives in `dest`, and a second
    /// file with the same course id would fail the next `load_dir`.
    fn drop_picked_if_in_dir(&mut self, picked: &Path, dest: &Path) {
        let in_dir = picked
            .parent()
            .map(canon)
            .is_some_and(|p| p == canon(&self.courses_dir));
        if in_dir && canon(picked) != canon(dest) {
            learn_core::fs::remove_file(picked).ok();
        }
    }

    /// Merge dialog → Merge: merge the picked course into the loaded one,
    /// validate the result, write it back to the base course's file and
    /// reload it in place.
    pub(crate) fn apply_merge(&mut self, d: &MergeDialog) -> anyhow::Result<()> {
        let Some(existing) = self.courses.iter().find(|c| c.meta.id == d.target_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.target_id);
        };
        let merged = merge::merge(existing, &d.course, &d.strategies);

        // The merged course must validate as a course file before we write
        // it (a merge can strand a prerequisite on a skipped exercise).
        let errors = validation_errors(&merged);
        if !errors.is_empty() {
            anyhow::bail!("{}", errors.join("; "));
        }

        let dest = existing
            .source
            .clone()
            .context("the loaded course has no file")?;
        learn_core::fs::write(&dest, loader::dump(&merged))
            .with_context(|| format!("writing `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let content = content_summary(&fresh);
        if let Some(i) = self.courses.iter().position(|c| c.meta.id == fresh.meta.id) {
            self.courses[i] = fresh.clone();
        }
        self.refresh_hashes(&fresh);
        self.drop_picked_if_in_dir(&d.picked, &dest);
        self.invalidate_gathered();
        self.set_message(true, format!("Merged into “{title}” — {content}."));
        Ok(())
    }

    /// Merge dialog → Replace: the picked file's content replaces the base
    /// course's file (same course id).
    pub(crate) fn apply_replace(&mut self, d: &MergeDialog) -> anyhow::Result<()> {
        let Some(existing) = self.courses.iter().find(|c| c.meta.id == d.target_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.target_id);
        };
        let dest = existing
            .source
            .clone()
            .context("the loaded course has no file")?;
        learn_core::fs::copy(&d.picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let content = content_summary(&fresh);
        if let Some(i) = self.courses.iter().position(|c| c.meta.id == fresh.meta.id) {
            self.courses[i] = fresh.clone();
        }
        self.refresh_hashes(&fresh);
        self.drop_picked_if_in_dir(&d.picked, &dest);
        self.invalidate_gathered();
        self.set_message(true, format!("Replaced “{title}” — {content}."));
        Ok(())
    }

    /// Remove dialog → Remove: delete the course file, optionally its
    /// database records, then drop it from memory.
    pub(crate) fn remove_course(&mut self, d: &RemoveDialog) -> anyhow::Result<()> {
        let Some(course) = self.courses.iter().find(|c| c.meta.id == d.course_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.course_id);
        };
        let title = course.meta.title.clone();

        // The file goes first — a missing file is not fatal (the course
        // still leaves the list).
        if let Some(src) = &course.source {
            match learn_core::fs::remove_file(src) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(
                        anyhow::Error::new(e).context(format!("removing `{}`", src.display()))
                    );
                }
            }
        }

        if d.remove_records {
            // srs/lessons/exclusions before course_meta — their FKs point
            // at course_meta.
            self.with_conn(|conn| {
                SqliteSrs::new(conn).delete_for_course(&d.course_id)?;
                SqliteLessons::new(conn).delete_for_course(&d.course_id)?;
                SqliteExclusions::new(conn).delete_for_course(&d.course_id)?;
                SqliteAttempts::new(conn).delete_for_course(&d.course_id)?;
                SqliteCourseMeta::new(conn).delete(&d.course_id)?;
                SqliteSessions::new(conn).strip_course(&d.course_id)?;
                Ok(())
            })?;
        }

        if let Some(i) = self.courses.iter().position(|c| c.meta.id == d.course_id) {
            self.courses.remove(i);
            self.selected.remove(i);
        }
        self.persist_selected();
        self.content_hashes
            .retain(|k, _| !k.starts_with(&format!("{}:", d.course_id)));
        self.expanded_courses.retain(|id| id != &d.course_id);
        if self
            .read_open
            .as_ref()
            .is_some_and(|(c, _)| *c == d.course_id)
        {
            self.read_open = None;
        }
        self.invalidate_gathered();
        self.set_message(true, format!("Removed “{title}”."));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use learn_core::loader;
    use learn_core::merge::MergeStrategy;
    use learn_core::storage::{CourseMetaRepository, SqliteCourseMeta};

    use super::*;

    /// A workspace fixture file.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../courses")
            .join(name)
    }

    /// A fresh temp directory (unique per call).
    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("learn_courses_{tag}_{}", uuid::Uuid::new_v4()));
        learn_core::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn suggest_name_finds_a_free_stem() {
        let dir = temp_dir("suggest");
        learn_core::fs::write(dir.join("course.toml"), "").unwrap();
        learn_core::fs::write(dir.join("course-2.toml"), "").unwrap();
        assert_eq!(suggest_name(&dir, "course.toml"), "course-3.toml");
        learn_core::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_new_name_rejects_empty_separator_and_taken() {
        let dir = temp_dir("validate");
        learn_core::fs::write(dir.join("taken.toml"), "").unwrap();
        assert_eq!(validate_new_name(&dir, "   "), Err(NameIssue::Empty));
        assert_eq!(
            validate_new_name(&dir, "a/b.toml"),
            Err(NameIssue::Separator)
        );
        assert_eq!(
            validate_new_name(&dir, "a\\b.toml"),
            Err(NameIssue::Separator)
        );
        assert_eq!(validate_new_name(&dir, "taken.toml"), Err(NameIssue::Taken));
        assert_eq!(validate_new_name(&dir, "free.toml"), Ok(()));
        learn_core::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn final_name_appends_the_extension() {
        assert_eq!(final_name("course"), "course.toml");
        assert_eq!(final_name("course.toml"), "course.toml");
        assert_eq!(final_name("  spaced  "), "spaced.toml");
    }

    /// Plain copy-in: an external file lands in the courses dir and is
    /// loaded + selected.
    #[test]
    fn process_picked_copies_an_external_file_in() {
        let dir = temp_dir("add");
        let db = temp_dir("add-db").join("learn.db");
        let mut app = LearnApp::new(Vec::new(), db.clone(), dir.clone());
        let external = temp_dir("add-src").join("english.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        app.process_picked(&external).unwrap();

        assert_eq!(app.courses.len(), 1);
        assert_eq!(app.courses[0].meta.id, "english");
        assert_eq!(app.courses[0].source, Some(dir.join("english.toml")));
        assert_eq!(app.selected, [true]);
        assert!(app.banner.is_some(), "success banner");
        assert!(
            learn_core::fs::exists(&dir.join("english.toml")),
            "the copy landed"
        );

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Name conflict (different id) → the rename dialog opens with a free
    /// suggestion.
    #[test]
    fn process_picked_opens_the_rename_dialog_on_name_conflict() {
        let dir = temp_dir("conflict");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("conflict-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());

        // An external file *named* math.toml but with the english id.
        let external = temp_dir("conflict-src").join("math.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        app.process_picked(&external).unwrap();

        let dialog = app.rename_dialog.expect("rename dialog");
        assert_eq!(dialog.target, "math-2.toml");
        assert!(app.courses.len() == 1, "nothing added yet");

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Id conflict → the merge dialog opens; merging writes the merged
    /// course back to the base file and reloads it in place.
    #[test]
    fn merge_flow_writes_the_merged_course_back() {
        let dir = temp_dir("merge");
        let base_src = dir.join("math.toml");
        learn_core::fs::copy(fixture("math.toml"), &base_src).unwrap();
        let base = loader::load_file(&base_src).unwrap();
        let db = temp_dir("merge-db").join("learn.db");
        let mut app = LearnApp::new(vec![base], db.clone(), dir.clone());

        // Incoming: the english file re-id'd as `math`, sharing math-001.
        let mut incoming = loader::load_file(&fixture("english.toml")).unwrap();
        incoming.meta.id = "math".into();
        incoming.exercises[0].id = "math-001".into();
        let external = temp_dir("merge-src").join("incoming.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        let dialog = MergeDialog {
            picked: external.clone(),
            course: incoming,
            target_id: "math".into(),
            strategies: HashMap::from([("math-001".to_string(), MergeStrategy::Rename)]),
            error: None,
        };
        app.apply_merge(&dialog).unwrap();

        let merged = loader::load_file(&base_src).unwrap();
        // math (6) + english (7) — the collision renamed to math-001-2.
        assert_eq!(merged.exercises.len(), 13);
        assert!(merged.exercise("math-001-2").is_some());
        assert_eq!(
            merged.exercise("math-001").unwrap().difficulty,
            loader::load_file(&fixture("math.toml"))
                .unwrap()
                .exercise("math-001")
                .unwrap()
                .difficulty,
            "Rename keeps the base exercise"
        );
        // The picked file lived outside the dir ⇒ it survives.
        assert!(learn_core::fs::exists(&external));
        // The app's in-memory course was replaced in place.
        assert_eq!(app.courses.len(), 1);
        assert_eq!(app.courses[0].exercises.len(), 13);

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Multi-select: several picked files all land in the courses dir,
    /// inserted in `load_dir` order (sorted by file name) regardless of
    /// the pick order.
    #[test]
    fn add_queue_adds_several_files_at_once() {
        let dir = temp_dir("queue");
        let db = temp_dir("queue-db").join("learn.db");
        let mut app = LearnApp::new(Vec::new(), db.clone(), dir.clone());
        let src = temp_dir("queue-src");
        let math = src.join("math.toml");
        let english = src.join("english.toml");
        learn_core::fs::copy(fixture("math.toml"), &math).unwrap();
        learn_core::fs::copy(fixture("english.toml"), &english).unwrap();

        // Queue in the *reverse* file-name order on purpose.
        app.add_queue.extend([math, english]);
        app.process_queue();

        let ids: Vec<&str> = app.courses.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["english", "math"], "inserted in load_dir order");
        assert!(learn_core::fs::exists(&dir.join("english.toml")));
        assert!(learn_core::fs::exists(&dir.join("math.toml")));
        assert_eq!(app.selected, [true, true]);
        assert!(app.add_queue.is_empty());

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// A conflict dialog pauses the queue; resolving it resumes with the
    /// next picked file.
    #[test]
    fn add_queue_pauses_on_conflict_and_resumes() {
        let dir = temp_dir("queue2");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("queue2-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());
        let src = temp_dir("queue2-src");
        // File 1: named like the loaded course's file (rename dialog).
        let a = src.join("math.toml");
        learn_core::fs::copy(fixture("english.toml"), &a).unwrap();
        // File 2: plain copy-in — waits behind file 1's dialog.
        let b = src.join("logic.toml");
        learn_core::fs::copy(fixture("logic.toml"), &b).unwrap();
        app.add_queue.extend([a.clone(), b.clone()]);
        app.process_queue();

        assert!(app.rename_dialog.is_some(), "file 1 opens the dialog");
        assert_eq!(app.add_queue.len(), 1, "file 2 waits");
        assert_eq!(app.courses.len(), 1);

        // Resolve file 1 the way the dialog's Add button does …
        let d = app.rename_dialog.take().expect("dialog");
        let name = final_name(&d.target);
        app.copy_and_add(&d.picked, &name).unwrap();
        // … then the queue resumes with file 2.
        app.process_queue();

        let ids: Vec<&str> = app.courses.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["logic", "english", "math"], "sorted by file name");
        assert!(app.add_queue.is_empty());

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Remove flow: file + records go, the course leaves the list.
    #[test]
    fn remove_flow_deletes_file_and_records() {
        let dir = temp_dir("remove");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("remove-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());

        // A course_meta row for the course (the FK target of srs_state).
        let meta = app.courses[0].meta.clone();
        app.with_conn(move |conn| Ok(SqliteCourseMeta::new(conn).upsert(&meta, "hash")?))
            .unwrap();

        let dialog = RemoveDialog {
            course_id: "math".into(),
            remove_records: true,
        };
        app.remove_course(&dialog).unwrap();

        assert!(app.courses.is_empty());
        assert!(
            !learn_core::fs::exists(&dir.join("math.toml")),
            "the file went"
        );
        assert!(
            app.with_conn(|conn| Ok(SqliteCourseMeta::new(conn).get("math")?))
                .unwrap()
                .is_none()
        );

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }
}
