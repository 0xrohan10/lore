//! End-to-end tests that drive the built `lore` binary.
//!
//! Every test runs against its own temporary wiki with both `LORE_CONFIG` and
//! `LORE_PATH` set, so nothing here can reach the developer's real config or docs.
//! `VISUAL` is always removed and `EDITOR` always set, so a test can never fall
//! through to an interactive editor and hang.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

#[test]
fn plain_project_is_read_only_and_separate_from_managed_wiki() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document("recipes", "ops", "personal", "privateword");
    let config = fs::read(&fixture.config).unwrap();
    let root = fixture.home.join("project");
    fs::create_dir(&root).unwrap();
    let source = "# Index\r\n[details](./Notes.md#ref-1)\r\n[local](#index)";
    let notes = "<a id=\"ref-1\"></a>\n\n> Freight tracking\n\n<a id=\"ref-2\"></a>\n\nNext\n";
    fs::write(root.join("Index.md"), source).unwrap();
    fs::write(root.join("Notes.md"), notes).unwrap();
    let cg =
        |args: &[&str]| fixture.run(&[&["--plain", root.to_str().unwrap()][..], args].concat());
    assert_eq!(cg(&["check"]).stdout, "Valid: 2 document(s)\n");
    assert_eq!(cg(&["list"]).stdout, "Index.md\tIndex\nNotes.md\tNotes\n");
    assert_eq!(cg(&["show", "Index.md"]).stdout, source);
    assert_eq!(
        cg(&["show", "./Notes.md#ref-1"]).stdout,
        "<a id=\"ref-1\"></a>\n\n> Freight tracking\n\n"
    );
    for command in ["search", "context"] {
        let result = cg(&[command, "freight"]);
        assert!(result.success(), "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().find_map(|s| s.strip_prefix("path: ")),
            Some("Notes.md")
        );
    }
    let missing = cg(&["context", "privateword"]);
    assert!(missing.success() && missing.stdout.is_empty());
    for command in ["init", "add", "edit", "rm", "drafts"] {
        assert!(!cg(&[command, "Index"]).success());
    }
    assert_eq!(fs::read(&fixture.config).unwrap(), config);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    assert_eq!(fs::read_to_string(root.join("Index.md")).unwrap(), source);
    assert_eq!(fs::read_to_string(root.join("Notes.md")).unwrap(), notes);
}

#[cfg(unix)]
#[test]
fn plain_index_excludes_nested_files_and_rejects_symlinks() {
    let fixture = Fixture::new();
    let nested = fixture.wiki.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("Hidden.md"), "nested").unwrap();
    fs::write(fixture.wiki.join("Visible.md"), "visible").unwrap();
    std::os::unix::fs::symlink(&fixture.editor, fixture.wiki.join("Outside.md")).unwrap();
    let path = fixture.wiki.to_str().unwrap();
    let list = fixture.run(&["--plain", path, "list"]);
    assert!(list.success());
    assert_eq!(list.stdout, "Visible.md\tVisible\n");
    assert!(!fixture.run(&["--plain", path, "check"]).success());
    let outside = fixture.run(&["--plain", path, "show", "Outside.md"]);
    assert!(!outside.success() && outside.stdout.is_empty());
}

#[test]
fn plain_check_rejects_missing_targets_but_retrieval_still_works() {
    let fixture = Fixture::new();
    fs::create_dir(&fixture.wiki).unwrap();
    let path = fixture.wiki.to_str().unwrap();
    let run = |args: &[&str]| fixture.run(&[&["--plain", path][..], args].concat());
    for target in ["Missing.md", "Guide.md#missing", "#missing", "../Guide.md"] {
        fs::write(
            fixture.wiki.join("Guide.md"),
            format!("# Start\n[link]({target})\n## Next Steps\nMore\n## End\n"),
        )
        .unwrap();
        assert!(!run(&["check"]).success());
        assert!(!run(&["show", target]).success());
        assert_eq!(
            run(&["show", "Guide#next-steps"]).stdout,
            "## Next Steps\nMore\n"
        );
    }
}

const LORE: &str = env!("CARGO_BIN_EXE_lore");

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Output {
    fn success(&self) -> bool {
        self.code == Some(0)
    }
}

struct Fixture {
    home: PathBuf,
    wiki: PathBuf,
    config: PathBuf,
    editor: PathBuf,
    appender: PathBuf,
    repairer: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let unique = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("lore-cli-{}-{unique}", std::process::id()));
        fs::create_dir_all(&home).unwrap();

        let fixture = Self {
            wiki: home.join("wiki"),
            config: home.join("config.toml"),
            editor: home.join("editor.sh"),
            appender: home.join("appender.sh"),
            repairer: home.join("repairer.sh"),
            home,
        };
        fixture.write_editors();
        fixture
    }

    /// A POSIX-sh stand-in for `$EDITOR` that fills in the empty `summary` field
    /// of every file it is handed, which is what a human would do with the template.
    fn write_editors(&self) {
        // Rewrites a file as a valid document, deriving its metadata from its path.
        fs::write(
            &self.repairer,
            "#!/bin/sh\n\
             for target in \"$@\"; do\n\
             \x20 slug=$(basename \"$target\" .md)\n\
             \x20 domain=$(basename \"$(dirname \"$target\")\")\n\
             \x20 kind=$(basename \"$(dirname \"$(dirname \"$target\")\")\")\n\
             \x20 printf -- '---\\ntitle: %s\\nsummary: Repaired by the test editor\\ntags: []\\nkind: %s\\ndomain: %s\\nslug: %s\\n---\\n\\nBody.\\n' \\\n\
             \x20   \"$slug\" \"${kind%s}\" \"$domain\" \"$slug\" > \"$target\"\n\
             done\n",
        )
        .unwrap();
        fs::write(
            &self.appender,
            "#!/bin/sh\nfor target in \"$@\"; do\n  printf '%s\\n' 'Appended by the test editor.' >> \"$target\"\ndone\n",
        )
        .unwrap();
        fs::write(
            &self.editor,
            "#!/bin/sh\n\
             for target in \"$@\"; do\n\
             \x20 output=\"$target.edited\"\n\
             \x20 while IFS= read -r line; do\n\
             \x20   case \"$line\" in\n\
             \x20     summary:*) printf '%s\\n' \"summary: Written by the test editor\" ;;\n\
             \x20     summary\\ =*) printf '%s\\n' 'summary = \"Written by the test editor\"' ;;\n\
             \x20     *) printf '%s\\n' \"$line\" ;;\n\
             \x20   esac\n\
             \x20 done < \"$target\" > \"$output\"\n\
             \x20 mv \"$output\" \"$target\"\n\
             done\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for script in [&self.editor, &self.appender, &self.repairer] {
                fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(LORE);
        command
            .env("LORE_CONFIG", &self.config)
            .env_remove("VISUAL")
            // Overridden per-test where the editor actually matters; `true` keeps
            // any unexpected editor launch from blocking.
            .env("EDITOR", "true");
        command
    }

    /// Runs `lore` with `LORE_PATH` pointing at this fixture's wiki.
    fn run(&self, arguments: &[&str]) -> Output {
        let mut command = self.command();
        command.env("LORE_PATH", &self.wiki);
        run(command, arguments)
    }

    /// Runs `lore` without `LORE_PATH`, so the location must come from the saved config.
    fn run_without_path(&self, arguments: &[&str]) -> Output {
        run(self.command(), arguments)
    }

    /// Runs `lore` with the summary-filling editor installed.
    fn run_editing(&self, arguments: &[&str]) -> Output {
        let mut command = self.command();
        command
            .env("LORE_PATH", &self.wiki)
            .env("EDITOR", &self.editor);
        run(command, arguments)
    }

    fn run_with_editor(&self, editor: &str, arguments: &[&str]) -> Output {
        let mut command = self.command();
        command.env("LORE_PATH", &self.wiki).env("EDITOR", editor);
        run(command, arguments)
    }

    fn init(&self) -> &Self {
        let output = self.run_without_path(&["init", self.wiki.to_str().unwrap()]);
        assert!(output.success(), "init failed: {}", output.stderr);
        self
    }

    /// Writes a already-valid document straight to disk, skipping the editor.
    fn write_document(&self, kind: &str, domain: &str, slug: &str, body: &str) -> PathBuf {
        let directory = self.wiki.join(kind).join(domain);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{slug}.md"));
        let singular = kind.trim_end_matches('s');
        fs::write(
            &path,
            format!(
                "---\ntitle: {slug}\nsummary: Summary for {slug}\ntags:\n  - {domain}\n\
                 kind: {singular}\ndomain: {domain}\nslug: {slug}\n---\n\n{body}\n"
            ),
        )
        .unwrap();
        path
    }

    fn drafts(&self) -> Vec<PathBuf> {
        let drafts = self.wiki.join(".lore-drafts");
        match fs::read_dir(&drafts) {
            Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn run(mut command: Command, arguments: &[&str]) -> Output {
    let output = command
        .args(arguments)
        .output()
        .expect("failed to run lore");
    Output {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

// ---- dispatch and argument handling ----

#[test]
fn help_and_version_do_not_require_a_wiki() {
    let fixture = Fixture::new();
    for arguments in [&["--help"], &["-h"]] {
        let output = fixture.run(arguments);
        assert!(output.success(), "{arguments:?} failed: {}", output.stderr);
        assert!(output.stdout.contains("Usage:"));
    }
    for arguments in [&["--version"], &["-v"]] {
        let output = fixture.run(arguments);
        assert!(output.success());
        assert!(output.stdout.starts_with("lore "));
    }
}

#[test]
fn unknown_options_are_rejected() {
    let fixture = Fixture::new();
    fixture.init();
    let output = fixture.run(&["--bogus"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("unknown option `--bogus`"));
}

/// A usage error should not be reported as a missing wiki, which is what the user
/// hits when they mistype a flag before ever running `lore init`.
#[test]
fn unknown_options_are_rejected_before_the_wiki_is_needed() {
    let fixture = Fixture::new();
    let output = fixture.run(&["--bogus"]);
    assert_eq!(output.code, Some(1));
    assert!(
        output.stderr.contains("unknown option `--bogus`"),
        "{}",
        output.stderr
    );
}

#[test]
fn commands_refuse_an_uninitialized_wiki() {
    let fixture = Fixture::new();
    for arguments in [vec!["check"], vec!["list"], vec!["show", "anything"]] {
        let output = fixture.run(&arguments);
        assert_eq!(output.code, Some(1), "{arguments:?} should have failed");
        assert!(output.stderr.contains("not initialized"));
    }
}

// ---- init ----

#[test]
fn init_creates_the_layout_and_persists_the_location() {
    let fixture = Fixture::new();
    let output = fixture.run_without_path(&["init", fixture.wiki.to_str().unwrap()]);

    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("Initialized lore at"));
    assert!(fixture.wiki.join("principles").is_dir());
    assert!(fixture.wiki.join("recipes").is_dir());
    assert!(fixture.wiki.join(".lore.toml").is_file());
    assert!(fixture.config.is_file());

    // The saved config alone is enough to find the wiki again.
    let check = fixture.run_without_path(&["check"]);
    assert!(check.success(), "{}", check.stderr);
}

#[test]
fn init_rejects_more_than_one_path() {
    let fixture = Fixture::new();
    let output = fixture.run_without_path(&["init", "/tmp/one", "/tmp/two"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("init accepts at most one path"));
}

#[test]
fn init_requires_a_path_when_stdin_is_not_a_terminal() {
    let fixture = Fixture::new();
    let output = fixture.run_without_path(&["init"]);
    assert_eq!(output.code, Some(1));
    assert!(output
        .stderr
        .contains("init requires a path when stdin is not a terminal"));
}

// ---- add ----

#[test]
fn add_creates_a_document_through_the_editor() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run_editing(&[
        "add",
        "--kind",
        "principle",
        "--domain",
        "rust",
        "Deep Modules",
    ]);
    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("Created"));

    let path = fixture.wiki.join("principles/rust/deep-modules.md");
    assert!(path.is_file());
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("summary: Written by the test editor"));

    // The pending transaction marker is cleaned up once the document commits.
    assert!(!fixture
        .wiki
        .join("principles/rust/.deep-modules.lore-pending")
        .exists());

    let list = fixture.run(&["list"]);
    assert!(list.stdout.contains("deep-modules\tprinciple\trust"));
}

#[test]
fn add_accepts_short_flags_and_a_text_format() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run_editing(&[
        "add",
        "-k",
        "recipe",
        "-d",
        "ops",
        "-f",
        "txt",
        "Release Checklist",
    ]);
    assert!(output.success(), "{}", output.stderr);
    assert!(fixture
        .wiki
        .join("recipes/ops/release-checklist.txt")
        .is_file());
    assert!(fixture
        .wiki
        .join("recipes/ops/.release-checklist.lore.toml")
        .is_file());
}

#[test]
fn add_reports_missing_and_malformed_arguments() {
    let fixture = Fixture::new();
    fixture.init();

    let cases: [(&[&str], &str); 6] = [
        (&["add", "--domain", "rust", "Title"], "add requires --kind"),
        (
            &["add", "--kind", "principle", "Title"],
            "add requires --domain",
        ),
        (
            &["add", "--kind", "principle", "--domain", "rust"],
            "add requires a title",
        ),
        (&["add", "--kind"], "--kind requires a value"),
        (
            &["add", "--kind", "wrong", "--domain", "rust", "T"],
            "kind must be `principle` or `recipe`",
        ),
        (
            &[
                "add",
                "--kind",
                "principle",
                "--domain",
                "rust",
                "--nope",
                "T",
            ],
            "unknown add option `--nope`",
        ),
    ];
    for (arguments, expected) in cases {
        let output = fixture.run(arguments);
        assert_eq!(output.code, Some(1), "{arguments:?} should have failed");
        assert!(
            output.stderr.contains(expected),
            "{arguments:?} stderr was {:?}, expected {expected:?}",
            output.stderr
        );
    }
}

#[test]
fn add_preserves_the_draft_when_the_editor_leaves_it_invalid() {
    let fixture = Fixture::new();
    fixture.init();

    // `true` exits cleanly without filling in the required summary.
    let output = fixture.run_with_editor(
        "true",
        &["add", "-k", "principle", "-d", "rust", "Unfinished"],
    );

    assert_eq!(output.code, Some(1));
    assert!(
        output.stderr.contains("draft preserved in"),
        "{}",
        output.stderr
    );
    assert!(!fixture.wiki.join("principles/rust/unfinished.md").exists());
    assert_eq!(fixture.drafts().len(), 1);
}

#[test]
fn a_failing_editor_is_reported() {
    let fixture = Fixture::new();
    fixture.init();

    let output =
        fixture.run_with_editor("false", &["add", "-k", "principle", "-d", "rust", "Doomed"]);
    assert_eq!(output.code, Some(1));
    assert!(
        output.stderr.contains("editor exited with status"),
        "{}",
        output.stderr
    );
}

#[test]
fn an_unlaunchable_editor_is_reported() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run_with_editor(
        "/nonexistent/editor",
        &["add", "-k", "principle", "-d", "rust", "Doomed"],
    );
    assert_eq!(output.code, Some(1));
    assert!(
        output.stderr.contains("could not run editor"),
        "{}",
        output.stderr
    );
}

// ---- retrieval ----

#[test]
fn show_prints_metadata_and_body() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document(
        "principles",
        "rust",
        "typed-errors",
        "Model failures explicitly.",
    );

    let output = fixture.run(&["show", "typed-errors"]);
    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("slug: typed-errors"));
    assert!(output
        .stdout
        .contains("path: principles/rust/typed-errors.md"));
    assert!(output.stdout.contains("Model failures explicitly."));
}

#[test]
fn show_rejects_an_unknown_slug() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run(&["show", "absent"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("no document has slug `absent`"));
}

#[test]
fn context_prints_ranked_excerpts() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document(
        "principles",
        "rust",
        "typed-errors",
        "Use Result everywhere.",
    );
    fixture.write_document("recipes", "testing", "boundaries", "Test at the seams.");

    let output = fixture.run(&["context", "typed errors"]);
    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.starts_with("## typed-errors"));
    assert!(output.stdout.contains("score:"));
}

#[test]
fn context_exits_zero_when_nothing_matches_but_search_does_not() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document(
        "principles",
        "rust",
        "typed-errors",
        "Use Result everywhere.",
    );

    // `context` is agent-facing: no relevant guidance is an answer, not a failure.
    let context = fixture.run(&["context", "zzzzznomatch"]);
    assert!(
        context.success(),
        "context should exit 0: {}",
        context.stderr
    );
    assert!(context.stdout.is_empty());
    assert!(context.stderr.contains("no documents match"));

    // `search` keeps grep-like semantics.
    let search = fixture.run(&["search", "zzzzznomatch"]);
    assert_eq!(search.code, Some(1));
    assert!(search.stderr.contains("no documents match"));
}

#[test]
fn a_bare_query_falls_through_to_search() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document(
        "principles",
        "rust",
        "typed-errors",
        "Use Result everywhere.",
    );

    let output = fixture.run(&["typed", "errors"]);
    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("## typed-errors"));
}

#[test]
fn list_and_check_report_every_document() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document("principles", "rust", "typed-errors", "Body.");
    fixture.write_document("recipes", "testing", "boundaries", "Body.");

    let list = fixture.run(&["ls"]);
    assert!(list.success(), "{}", list.stderr);
    assert_eq!(list.stdout.lines().count(), 2);

    let check = fixture.run(&["check"]);
    assert!(check.success(), "{}", check.stderr);
    assert!(check.stdout.contains("Valid: 2 document(s)"));
}

// ---- degradation on a broken document ----

#[test]
fn one_broken_document_does_not_hide_the_others() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document(
        "principles",
        "rust",
        "typed-errors",
        "Use Result everywhere.",
    );
    fs::write(
        fixture.wiki.join("principles/rust/broken.md"),
        "no frontmatter at all\n",
    )
    .unwrap();

    // Retrieval still works, and names the file it skipped.
    for arguments in [
        vec!["list"],
        vec!["context", "typed"],
        vec!["show", "typed-errors"],
    ] {
        let output = fixture.run(&arguments);
        assert!(output.success(), "{arguments:?} failed: {}", output.stderr);
        assert!(
            output.stderr.contains("warning:") && output.stderr.contains("broken.md"),
            "{arguments:?} should warn about broken.md, got {:?}",
            output.stderr
        );
    }

    // `check` stays strict.
    let check = fixture.run(&["check"]);
    assert_eq!(check.code, Some(1));
    assert!(check.stderr.contains("broken.md"));
}

// ---- drafts ----

/// Abandoned edits are preserved on purpose, but nothing else reports them, so they
/// accumulate unseen without a way to list and clear them.
#[test]
fn drafts_are_listed_and_prunable() {
    let fixture = Fixture::new();
    fixture.init();
    assert!(fixture.run(&["drafts"]).stdout.is_empty());

    // `true` exits cleanly without filling in the required summary.
    for title in ["First Attempt", "Second Attempt"] {
        let output =
            fixture.run_with_editor("true", &["add", "-k", "principle", "-d", "rust", title]);
        assert_eq!(output.code, Some(1));
    }

    let listed = fixture.run(&["drafts"]);
    assert!(listed.success(), "{}", listed.stderr);
    assert_eq!(listed.stdout.lines().count(), 2);
    assert!(listed.stdout.contains("first-attempt.md"));
    assert!(listed.stdout.contains(".lore-drafts/"));

    let pruned = fixture.run(&["drafts", "prune"]);
    assert!(pruned.success(), "{}", pruned.stderr);
    assert!(pruned.stdout.contains("Removed 2 draft(s)"));
    assert!(fixture.run(&["drafts"]).stdout.is_empty());
    assert!(fixture.drafts().is_empty());
}

#[test]
fn drafts_rejects_an_unknown_subcommand() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run(&["drafts", "explode"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("unknown drafts command `explode`"));
}

// ---- removal ----

#[test]
fn remove_deletes_an_unreferenced_document() {
    let fixture = Fixture::new();
    fixture.init();
    let path = fixture.write_document("principles", "rust", "typed-errors", "Body.");

    let output = fixture.run(&["rm", "typed-errors"]);
    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("Removed"));
    assert!(!path.exists());
}

#[test]
fn remove_refuses_a_document_that_is_still_linked() {
    let fixture = Fixture::new();
    fixture.init();
    let target = fixture.write_document("principles", "rust", "typed-errors", "Body.");
    fixture.write_document("recipes", "testing", "boundaries", "See [[typed-errors]].");

    let output = fixture.run(&["remove", "typed-errors"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("linked from boundaries"));
    assert!(target.exists());
}

#[test]
fn remove_requires_a_slug() {
    let fixture = Fixture::new();
    fixture.init();

    let output = fixture.run(&["remove"]);
    assert_eq!(output.code, Some(1));
    assert!(output.stderr.contains("remove requires a slug"));
}

// ---- edit ----

#[test]
fn edit_applies_changes_and_revalidates() {
    let fixture = Fixture::new();
    fixture.init();
    let path = fixture.write_document("principles", "rust", "typed-errors", "Body.");

    let appender = fixture.appender.clone();
    let output = fixture.run_with_editor(appender.to_str().unwrap(), &["edit", "typed-errors"]);

    assert!(output.success(), "{}", output.stderr);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("Appended by the test editor."));
}

/// `edit` has to open a document precisely when it has become invalid, since that is
/// when it needs repairing.
#[test]
fn edit_repairs_a_document_that_is_invalid() {
    let fixture = Fixture::new();
    fixture.init();
    let path = fixture.write_document("principles", "rust", "typed-errors", "Body.");
    let blanked = fs::read_to_string(&path)
        .unwrap()
        .replace("summary: Summary for typed-errors", "summary: ''");
    fs::write(&path, blanked).unwrap();

    let output = fixture.run_editing(&["edit", "typed-errors"]);

    assert!(output.success(), "{}", output.stderr);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("summary: Written by the test editor"));
    assert!(fixture.run(&["check"]).success());
}

/// A broken file elsewhere in the wiki must not trap the editor loop, or `edit` could
/// never be used to work through more than one problem.
#[test]
fn edit_succeeds_despite_an_unrelated_broken_document() {
    let fixture = Fixture::new();
    fixture.init();
    let path = fixture.write_document("principles", "rust", "typed-errors", "Body.");
    fs::write(
        fixture.wiki.join("principles/rust/broken.md"),
        "no frontmatter at all\n",
    )
    .unwrap();

    let appender = fixture.appender.clone();
    let output = fixture.run_with_editor(appender.to_str().unwrap(), &["edit", "typed-errors"]);

    assert!(output.success(), "{}", output.stderr);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("Appended by the test editor."));
    assert!(output.stderr.contains("broken.md"), "{}", output.stderr);
}

/// A document too damaged to parse cannot name itself, so `edit` falls back to the
/// slug implied by its filename. Without this there is no way to repair it in place.
#[test]
fn edit_repairs_a_document_that_does_not_parse() {
    let fixture = Fixture::new();
    fixture.init();
    fs::create_dir_all(fixture.wiki.join("principles/rust")).unwrap();
    fs::write(
        fixture.wiki.join("principles/rust/broken.md"),
        "no frontmatter at all\n",
    )
    .unwrap();

    let repairer = fixture.repairer.clone();
    let output = fixture.run_with_editor(repairer.to_str().unwrap(), &["edit", "broken"]);

    assert!(output.success(), "{}", output.stderr);
    assert!(fixture.run(&["check"]).success());
    assert!(fixture
        .run(&["show", "broken"])
        .stdout
        .contains("Repaired by the test editor"));
}

/// A CRLF editor previously produced documents that could never be parsed at all.
#[test]
fn documents_with_crlf_line_endings_parse() {
    let fixture = Fixture::new();
    fixture.init();
    fs::create_dir_all(fixture.wiki.join("principles/rust")).unwrap();
    fs::write(
        fixture.wiki.join("principles/rust/crlf.md"),
        concat!(
            "---\r\ntitle: crlf\r\nsummary: Written by a CRLF editor\r\n",
            "tags: []\r\nkind: principle\r\ndomain: rust\r\nslug: crlf\r\n",
            "---\r\n\r\nBody.\r\n",
        ),
    )
    .unwrap();

    let check = fixture.run(&["check"]);
    assert!(check.success(), "{}", check.stderr);
    assert!(check.stdout.contains("Valid: 1 document(s)"));
    assert!(fixture
        .run(&["show", "crlf"])
        .stdout
        .contains("Written by a CRLF editor"));
}

/// `show` had the same defect `edit` did: a document whose metadata is invalid still
/// exists and should be inspectable, with its problems reported rather than hidden.
#[test]
fn show_displays_an_invalid_document_and_warns_about_it() {
    let fixture = Fixture::new();
    fixture.init();
    let path = fixture.write_document("principles", "rust", "typed-errors", "Body.");
    let blanked = fs::read_to_string(&path)
        .unwrap()
        .replace("summary: Summary for typed-errors", "summary: ''");
    fs::write(&path, blanked).unwrap();

    let output = fixture.run(&["show", "typed-errors"]);

    assert!(output.success(), "{}", output.stderr);
    assert!(output.stdout.contains("slug: typed-errors"));
    assert!(
        output.stderr.contains("has an empty `summary`"),
        "{}",
        output.stderr
    );
}

#[test]
fn wiki_paths_are_reported_relative_to_the_root() {
    let fixture = Fixture::new();
    fixture.init();
    fixture.write_document("principles", "rust", "typed-errors", "Body.");

    let output = fixture.run(&["list"]);
    assert!(output.success(), "{}", output.stderr);
    let path_column = output
        .stdout
        .lines()
        .next()
        .unwrap()
        .split('\t')
        .nth(3)
        .unwrap();
    assert_eq!(path_column, "principles/rust/typed-errors.md");
    assert!(!Path::new(path_column).is_absolute());
}
