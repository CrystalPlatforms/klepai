//! The bundled Brainstorm pipeline skills (v0.1.3, issue #69).
//!
//! Assumptions these tests encode:
//! - Seven texts ship compiled into the binary: the `brainstorm`
//!   orchestrator first, then the six phase skills in pipeline order. Every
//!   text is non-empty and written in English — no Polish anywhere (the
//!   app's skill voice is English, like the UI).
//! - The `brainstorm`/`brainstorm-*` prefix keeps the bundled set disjoint
//!   from the user's library: `read_skill`-equivalent resolution serves
//!   every bundled name through the fallback and still refuses unknown
//!   names; a user skill resolved by name wins over the fallback (library
//!   first — the prefix is a namespace convention, not a hard ban).
//! - The bundled cards are NOT store rows: `list_skills` never shows them,
//!   so the `/` palette can neither list nor disable them. Materialization
//!   writes the files a CLI brain opens, without creating rows.
//! - Materialization lands all seven files under
//!   `<library>/bundled/brainstorm/<name>.md`, at absolute paths a CLI's
//!   Read tool can open, and overwrites on every call — the on-disk copy
//!   always matches the binary (idempotent).
//! - The orchestrator text carries the pipeline rules as content, so a
//!   regression in the rules fails a test: every phase name, the marker
//!   format, stop-after-every-phase, the side-question rule, the artifact
//!   paths, the conditional dispatch, the never-commit/push TDD rule and
//!   the one-Ship-proposal rule (with no tag, no release).

use std::path::{Path, PathBuf};

use klepai_lib::skills::{bundled_index_block, SkillStore};
use klepai_lib::store::Store;

/// Unique per-test temp dir; cleared before the run so leftovers never
/// interfere.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klepai-brainstorm-skills-tests-{}-{}",
        std::process::id(),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir should be creatable");
    dir
}

/// One scratch library + store pair, removed on drop.
struct Scratch {
    skills: SkillStore,
    store: Store,
    dir: PathBuf,
}

impl Scratch {
    fn open(test: &str) -> Self {
        let dir = temp_dir(test);
        let skills = SkillStore::open(&dir.join("lib")).expect("skill library should open");
        let store = Store::open(&dir.join("klepai.db")).expect("store should open");
        Self { skills, store, dir }
    }

    /// Imports a markdown skill under an exact name — the collision probe.
    fn import_named(&self, name: &str, body: &str) -> i64 {
        let source = self.dir.join(format!("source-{name}.md"));
        std::fs::write(
            &source,
            format!("---\nname: {name}\ndescription: {name} user copy\n---\n\n{body}"),
        )
        .expect("fixture should write");
        self.skills
            .import(&self.store, &source)
            .expect("import should succeed")
            .id
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const BUNDLED_NAMES: [&str; 7] = [
    "brainstorm",
    "brainstorm-ask",
    "brainstorm-blueprint",
    "brainstorm-carve",
    "brainstorm-dispatch",
    "brainstorm-tdd",
    "brainstorm-ship",
];

const POLISH_LETTERS: [char; 18] = [
    'ą', 'ć', 'ę', 'ł', 'ń', 'ó', 'ś', 'ź', 'ż', 'Ą', 'Ć', 'Ę', 'Ł', 'Ń', 'Ó', 'Ś', 'Ź', 'Ż',
];

#[test]
fn the_registry_lists_seven_english_cards_in_pipeline_order() {
    let skills = SkillStore::bundled_skills();

    assert_eq!(skills.len(), 7);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name).collect();
    assert_eq!(names, BUNDLED_NAMES, "orchestrator first, pipeline order");

    for skill in skills {
        assert!(!skill.name.is_empty());
        assert!(
            !skill.description.is_empty(),
            "`{}` needs an index-card description",
            skill.name
        );
        assert!(
            !skill.text.trim().is_empty(),
            "`{}` ships a non-empty text",
            skill.name
        );
        let offenders: Vec<char> = (skill.description.chars())
            .chain(skill.text.chars())
            .filter(|ch| POLISH_LETTERS.contains(ch))
            .collect();
        assert!(
            offenders.is_empty(),
            "`{}` must be English-only, found {offenders:?}",
            skill.name
        );
    }
}

#[test]
fn read_skill_resolution_serves_every_bundled_name_and_refuses_unknown() {
    let scratch = Scratch::open("resolution");

    for name in BUNDLED_NAMES {
        let prompt = scratch
            .skills
            .skill_prompt_by_name(&scratch.store, name)
            .unwrap_or_else(|error| panic!("`{name}` must resolve through the fallback: {error}"));
        assert_eq!(prompt.name, name);
        assert_eq!(
            prompt.content, klepai_lib::skills::SkillStore::bundled_prompt(name).unwrap().content,
            "the fallback serves the compiled text verbatim"
        );
        assert!(!prompt.content.trim().is_empty());
    }

    // An unknown name — bundled-looking or not — is still refused.
    for unknown in ["brainstorm-nope", "no-such-skill"] {
        let error = scratch
            .skills
            .skill_prompt_by_name(&scratch.store, unknown)
            .expect_err("unknown names stay refused");
        assert!(
            error.to_string().contains(unknown),
            "the error names the missing skill: {error}"
        );
    }
}

#[test]
fn the_user_library_wins_over_the_bundled_fallback() {
    let scratch = Scratch::open("library-first");

    // A user skill parked on a bundled-looking name: resolution order is
    // library first. Nothing forbids the import — the prefix is a
    // namespace convention — so the ordering must stay pinned. (Enabled:
    // a disabled skill is refused before any resolution happens.)
    let id = scratch.import_named("brainstorm-carve", "the user's own carve body");
    scratch.skills.set_enabled(&scratch.store, id, true).expect("enable");

    let prompt = scratch
        .skills
        .skill_prompt_by_name(&scratch.store, "brainstorm-carve")
        .expect("the user copy resolves");
    assert_eq!(
        prompt.content.trim(),
        "the user's own carve body",
        "the library is searched before the bundled fallback"
    );
}

#[test]
fn materialization_writes_all_seven_files_and_overwrites_cleanly() {
    let scratch = Scratch::open("materialize");

    let cards = scratch.skills.materialize_bundled().expect("materialize");
    assert_eq!(cards.len(), 7);
    for card in &cards {
        let path = Path::new(&card.path);
        assert!(path.is_absolute(), "CLI brains need absolute paths: {}", card.path);
        assert!(
            path.starts_with(scratch.dir.join("lib").join("bundled").join("brainstorm")),
            "files land under bundled/brainstorm/: {}",
            card.path
        );
        let expected = klepai_lib::skills::SkillStore::bundled_skills()
            .iter()
            .find(|skill| skill.name == card.name)
            .expect("a card for every bundled skill")
            .text;
        let on_disk = std::fs::read_to_string(path).expect("the file should exist");
        assert_eq!(on_disk, expected, "`{}` matches the binary byte-for-byte", card.name);
    }

    // Idempotent: a tampered file is restored by the next call — the
    // on-disk copy always matches the binary.
    let victim = PathBuf::from(&cards[3].path);
    std::fs::write(&victim, "tampered").expect("tamper should write");
    let again = scratch.skills.materialize_bundled().expect("re-materialize");
    assert_eq!(again.len(), 7);
    let restored = std::fs::read_to_string(&victim).expect("file should exist");
    assert_ne!(restored, "tampered", "the overwrite repairs the copy");
}

#[test]
fn bundled_skills_never_become_rows_in_the_users_library() {
    let scratch = Scratch::open("no-rows");

    scratch.skills.materialize_bundled().expect("materialize");

    assert!(
        scratch.store.list_skills().expect("list should succeed").is_empty(),
        "the bundled pipeline is not a row the user could disable or delete"
    );

    // Even with a user skill in the library, no bundled name ever appears.
    scratch.import_named("notes", "plain notes body");
    let names: Vec<String> = scratch
        .store
        .list_skills()
        .expect("list should succeed")
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    for bundled in BUNDLED_NAMES {
        assert!(
            !names.iter().any(|name| name == bundled),
            "`{bundled}` must not appear in the library listing: {names:?}"
        );
    }
}

#[test]
fn the_orchestrator_text_carries_the_pipeline_rules() {
    let text = klepai_lib::skills::SkillStore::bundled_prompt("brainstorm")
        .expect("the orchestrator resolves")
        .content;

    // Every phase name, in the table the orchestrator leads with.
    for phase in ["Ask", "Blueprint", "Carve", "Dispatch", "TDD", "Ship"] {
        assert!(text.contains(phase), "the orchestrator names `{phase}`");
    }

    // The marker format the app scans for.
    assert!(
        text.contains("klepai:brainstorm phase="),
        "the marker format is spelled out"
    );

    // Stop after every phase, ask before moving on.
    assert!(
        text.contains("Stop after every phase"),
        "the stop-after-every-phase rule is stated"
    );

    // Side questions never derail the pipeline.
    assert!(
        text.contains("Side questions never derail"),
        "the side-question rule is stated"
    );

    // The artifact paths, flat in plans/.
    assert!(
        text.contains("plans/prd-<name>.md") && text.contains("plans/<name>.md"),
        "both artifact paths are stated"
    );

    // One Ship proposal per pipeline, no tag, no release.
    assert!(
        text.contains("One Ship proposal per pipeline"),
        "the ship-once rule is stated"
    );
    assert!(
        text.contains("No tag, no release"),
        "Ship stays commit-and-push sized"
    );
}

#[test]
fn the_phase_texts_carry_their_own_rules() {
    let text_of = |name: &str| {
        klepai_lib::skills::SkillStore::bundled_prompt(name)
            .expect("the phase skill resolves")
            .content
    };

    // Dispatch is conditional: GitHub via gh with git + gh, local files
    // otherwise, and a repo proposal when gh is wanted but missing.
    let dispatch = text_of("brainstorm-dispatch");
    assert!(
        dispatch.contains("gh issue create") && dispatch.contains("plans/issues/"),
        "both dispatch channels are stated"
    );
    assert!(
        dispatch.contains("propose creating the repo"),
        "a missing repo is proposed, never created unprompted"
    );

    // TDD: tests before code, never commit, never push.
    let tdd = text_of("brainstorm-tdd");
    assert!(tdd.contains("tests before code"), "tests come first");
    assert!(
        tdd.contains("git commit") && tdd.contains("git push") && tdd.contains("never"),
        "the no-commit/no-push rule is stated"
    );

    // Ship: proposed once on acceptance only, marker rules included.
    let ship = text_of("brainstorm-ship");
    assert!(
        ship.contains("once per pipeline") || ship.contains("proposed **once"),
        "Ship is proposed once, after ALL issues"
    );
    assert!(
        ship.contains("phase=\"ship\"") && ship.contains("phase=\"done\""),
        "the acceptance and completion markers are spelled out"
    );
}

#[test]
fn the_index_block_lists_every_card_and_points_at_the_read_channel() {
    let scratch = Scratch::open("index-block");
    let cards = scratch.skills.materialize_bundled().expect("materialize");

    // Server brains read through the read_skill tool — no file paths.
    let server_block = bundled_index_block(&cards, false);
    assert!(server_block.contains("## Brainstorm pipeline"));
    assert!(server_block.contains("read_skill"));
    assert!(server_block.contains("cannot disable"), "the unconditional guarantee is stated");
    for name in BUNDLED_NAMES {
        assert!(
            server_block.contains(&format!("- {name}:")),
            "the server block lists `{name}`"
        );
    }
    assert!(
        !server_block.contains("file:"),
        "the server block points at the tool, not at files"
    );
    for card in &cards {
        assert!(
            !server_block.contains(&card.path),
            "the server block carries no materialized path ({})",
            card.path
        );
    }

    // CLI brains open the materialized files with their Read tool — every
    // absolute path rides on its card.
    let cli_block = bundled_index_block(&cards, true);
    assert!(cli_block.contains("## Brainstorm pipeline"));
    assert!(cli_block.contains("Read tool"));
    assert!(!cli_block.contains("read_skill"));
    for card in &cards {
        assert!(
            cli_block.contains(&card.path),
            "the CLI block lists the materialized path for `{}`",
            card.name
        );
    }

    // The orchestrator leads both blocks.
    let orchestrator_at = |block: &str| block.find("- brainstorm:").expect("orchestrator card");
    assert!(
        orchestrator_at(&server_block) < server_block.find("- brainstorm-ask:").unwrap(),
        "the orchestrator card leads the server block"
    );
    assert!(
        orchestrator_at(&cli_block) < cli_block.find("- brainstorm-ask:").unwrap(),
        "the orchestrator card leads the CLI block"
    );
}
