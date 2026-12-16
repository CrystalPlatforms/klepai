//! Skills injection into server-model request assembly (issue #19 S3), the
//! one-shot invoked skill (issue #20 S4), and the on-demand rebuild
//! (issue #34).
//!
//! Assumptions these tests encode:
//! - `resolve_target` + `apply_skill_injection` is the exact mapping both
//!   server-model send paths use (`stream_reply` for Natural, `run_tool_loop`
//!   for Agent mode with a server brain) — asserting on its output asserts
//!   on the real pipeline.
//! - Prompts carry only the enabled set's index cards (name + description +
//!   how to read). Skill CONTENT never rides on a request: a server brain
//!   with tools pulls it through the `read_skill` tool. There is no size
//!   budget — the index stays light however big the skills are.
//! - A one-shot invocation works only on an ENABLED skill — a disabled one
//!   is invisible to the palette and refused by the backend (owner decision,
//!   2026-10-17). An invoked skill rides on exactly ONE request: the next
//!   request without an id carries the index again, not the content.
//! - With no skills in play the system prompt is untouched — `None` stays
//!   `None`, a user prompt stays byte-identical.

use std::path::PathBuf;

use klepai_lib::commands::{apply_skill_injection, resolve_target};
use klepai_lib::gateway::ChatOptions;
use klepai_lib::skills::SkillStore;
use klepai_lib::store::Store;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klepai-injection-tests-{}-{}",
        std::process::id(),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir should be creatable");
    dir
}

/// A conversation pinned to a server + model — the minimum `resolve_target`
/// needs to produce a real request target.
fn chat_ready_conversation(store: &Store) -> i64 {
    let server = store
        .create_server("mock", "ollama", "http://127.0.0.1:11434", None)
        .expect("server should create");
    let conv = store.create_conversation(None).expect("conversation");
    store
        .set_conversation_model(conv.id, Some(server.id), Some("llama3:8b"))
        .expect("model pin should set");
    conv.id
}

/// Imports a markdown skill named `name` with `body` as its instruction
/// content (frontmatter-stripped body = exactly `body`).
fn import_skill(skills: &SkillStore, store: &Store, dir: &PathBuf, name: &str, body: &str) -> i64 {
    let source = dir.join(format!("{name}.md"));
    std::fs::write(
        &source,
        format!("---\nname: {name}\ndescription: {name} does things\n---\n\n{body}"),
    )
    .expect("fixture should write");
    skills
        .import(store, &source)
        .expect("import should succeed")
        .id
}

fn injected_prompt(store: &Store, skills: &SkillStore, conv: i64, skill_id: Option<i64>) -> ChatOptions {
    let (_, _, mut options) = resolve_target(store, conv).expect("target should resolve");
    apply_skill_injection(store, skills, &mut options, skill_id, false)
        .expect("injection should succeed");
    options
}

/// The same assembly with the Brainstorm flag on — the exact call the
/// Brainstorm send path makes (v0.1.3, issue #70).
fn brainstorm_prompt(store: &Store, skills: &SkillStore, conv: i64, skill_id: Option<i64>) -> ChatOptions {
    let (_, _, mut options) = resolve_target(store, conv).expect("target should resolve");
    apply_skill_injection(store, skills, &mut options, skill_id, true)
        .expect("injection should succeed");
    options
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

// ---- Brainstorm injection (v0.1.3, issue #70) ---------------------------------
//
// Assumptions these tests encode:
// - A Brainstorm send merges the bundled pipeline's index block into the
//   system prompt AFTER the user-skills block — both blocks ride: the
//   enabled set stays per its own settings, the bundled set joins
//   unconditionally. The orchestrator card leads the bundled block.
// - No skill setting can suppress the bundled block: with every user skill
//   disabled (or none imported at all) a Brainstorm prompt still carries
//   all seven cards.
// - The three other modes (`natural`, `agent`, `unrestricted` — the flag is
//   off for each) keep their prompts byte-identical to v0.1.2: no
//   "Brainstorm pipeline" heading, no bundled name anywhere, and with no
//   skills in play the prompt is exactly the UI hint, byte for byte.

#[test]
fn brainstorm_mode_merges_the_bundled_index_after_the_user_skills_block() {
    let dir = temp_dir("brainstorm-injection");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    let enabled = import_skill(&skills, &store, &dir, "greeter", "Always greet the user in Latin.");
    skills.set_enabled(&store, enabled, true).expect("enable");

    let prompt = brainstorm_prompt(&store, &skills, conv, None)
        .system_prompt
        .expect("a Brainstorm prompt should exist");

    // The user-skills block rides per its own settings…
    assert!(
        prompt.contains("## Skills") && prompt.contains("- greeter: greeter does things"),
        "the enabled user skill still travels: {prompt}"
    );
    // …and the bundled block joins after it, all seven cards, orchestrator
    // first.
    assert!(
        prompt.contains("## Brainstorm pipeline"),
        "the bundled index rides on a Brainstorm send: {prompt}"
    );
    for name in BUNDLED_NAMES {
        assert!(
            prompt.contains(&format!("- {name}:")),
            "the bundled block lists `{name}`: {prompt}"
        );
    }
    let user_block = prompt.find("## Skills").expect("user block");
    let bundled_block = prompt.find("## Brainstorm pipeline").expect("bundled block");
    assert!(
        user_block < bundled_block,
        "the bundled block comes after the user-skills block"
    );
    assert!(
        bundled_block < prompt.find("- brainstorm-ask:").expect("second card"),
        "the orchestrator card leads the bundled block"
    );
}

#[test]
fn no_skill_setting_can_suppress_the_bundled_block() {
    let dir = temp_dir("brainstorm-unconditional");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    // Zero skills in play at all: the bundled block still rides.
    let prompt = brainstorm_prompt(&store, &skills, conv, None)
        .system_prompt
        .expect("the bundled block alone creates a prompt");
    assert!(prompt.contains("## Brainstorm pipeline"));
    for name in BUNDLED_NAMES {
        assert!(prompt.contains(&format!("- {name}:")), "missing `{name}`: {prompt}");
    }

    // A user skill exists but is DISABLED: it stays out, the bundled block
    // stays in.
    import_skill(&skills, &store, &dir, "whisperer", "Answer only in whispers.");
    let prompt = brainstorm_prompt(&store, &skills, conv, None)
        .system_prompt
        .expect("prompt expected");
    assert!(
        !prompt.contains("whisperer") && !prompt.contains("whispers"),
        "a disabled user skill stays out: {prompt}"
    );
    assert!(
        prompt.contains("## Brainstorm pipeline") && prompt.contains("- brainstorm:"),
        "the bundled block survives disabled skill settings"
    );
}

#[test]
fn the_three_other_modes_keep_prompts_free_of_the_bundled_block() {
    let dir = temp_dir("non-brainstorm-regression");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    let enabled = import_skill(&skills, &store, &dir, "greeter", "Always greet the user in Latin.");
    skills.set_enabled(&store, enabled, true).expect("enable");

    // natural / agent / unrestricted all inject with the flag off — one
    // mapping, so one assertion covers the byte-identical regression: no
    // bundled heading, no bundled name, anywhere.
    let prompt = injected_prompt(&store, &skills, conv, None)
        .system_prompt
        .expect("the user-skills block should exist");
    assert!(
        prompt.contains("## Skills") && prompt.contains("- greeter:"),
        "the user block rides as before: {prompt}"
    );
    assert!(
        !prompt.contains("Brainstorm pipeline"),
        "no bundled heading leaks into another mode: {prompt}"
    );
    for name in BUNDLED_NAMES {
        assert!(
            !prompt.contains(name),
            "no bundled name (`{name}`) leaks into another mode: {prompt}"
        );
    }

    // With no skills in play the prompt stays EXACTLY the UI hint — the
    // v0.1.2 shape, byte for byte.
    let bare = temp_dir("non-brainstorm-bare");
    let bare_store = Store::open(&bare.join("klepai.db")).expect("store should open");
    let bare_skills = SkillStore::open(&bare.join("skills")).expect("library should open");
    let bare_conv = chat_ready_conversation(&bare_store);
    let options = injected_prompt(&bare_store, &bare_skills, bare_conv, None);
    assert_eq!(
        options.system_prompt.as_deref(),
        Some(klepai_lib::commands::UI_DIRECTIVES_HINT),
        "a non-Brainstorm prompt without skills is byte-identical to v0.1.2"
    );
}

#[test]
fn enabled_skill_index_reaches_the_prompt_and_content_stays_out() {
    let dir = temp_dir("enabled-disabled");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    let enabled = import_skill(
        &skills,
        &store,
        &dir,
        "greeter",
        "Always greet the user in Latin.",
    );
    // Imported but never enabled — the negative case.
    import_skill(&skills, &store, &dir, "whisperer", "Answer only in whispers.");
    skills
        .set_enabled(&store, enabled, true)
        .expect("enable should succeed");

    let options = injected_prompt(&store, &skills, conv, None);

    let prompt = options.system_prompt.expect("skills block should create a prompt");
    assert!(
        prompt.contains("## Skills")
            && prompt.contains("- greeter: greeter does things")
            && prompt.contains("read_skill"),
        "the enabled skill travels as an index card naming the read_skill tool"
    );
    assert!(
        !prompt.contains("Latin"),
        "skill content must not ride in the system prompt — the model reads it on demand"
    );
    assert!(
        !prompt.contains("whisperer") && !prompt.contains("whispers"),
        "a disabled skill must never reach the request"
    );
}

#[test]
fn the_index_stays_light_no_matter_how_big_the_skills_are() {
    let dir = temp_dir("no-cap");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    let big = import_skill(&skills, &store, &dir, "big", &"a".repeat(20 * 1024));
    let also_big = import_skill(&skills, &store, &dir, "also-big", &"b".repeat(20 * 1024));
    let small = import_skill(&skills, &store, &dir, "small", &"c".repeat(5 * 1024));
    for id in [big, also_big, small] {
        skills.set_enabled(&store, id, true).expect("enable");
    }

    let options = injected_prompt(&store, &skills, conv, None);
    let prompt = options.system_prompt.expect("skills block expected");

    // There is no budget to overflow: every enabled skill lands in the
    // index whatever its size, and no content rides at all — the model
    // pulls a skill's full text through read_skill when it needs it.
    for name in ["big", "also-big", "small"] {
        assert!(
            prompt.contains(&format!("- {name}: {name} does things")),
            "{name} is indexed regardless of size"
        );
    }
    assert!(
        !prompt.contains("aaaa") && !prompt.contains("bbbb") && !prompt.contains("cccc"),
        "no skill body rides in the prompt"
    );
    assert!(
        prompt.len() < 4 * 1024,
        "the index stays light however big the library grows: {} bytes",
        prompt.len()
    );
}

#[test]
fn a_disabled_skill_is_unavailable_and_an_enabled_one_shot_rides_on_one_request() {
    let dir = temp_dir("one-shot");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    let invoked = import_skill(
        &skills,
        &store,
        &dir,
        "translator",
        "Translate every reply to Polish.",
    );

    // The toggle is OFF — invoking by name must be refused, before anything
    // is injected (the palette already hides it; this is the backend guard).
    let (_, _, mut options) = resolve_target(&store, conv).expect("target should resolve");
    let error = apply_skill_injection(&store, &skills, &mut options, Some(invoked), false)
        .expect_err("a disabled skill must not be invocable");
    assert!(
        error.to_string().contains("disabled"),
        "the error names the problem: {error}"
    );
    assert_eq!(
        options.system_prompt, None,
        "a refused invocation leaves the request untouched"
    );

    // Enabled again: the one-shot attaches…
    skills.set_enabled(&store, invoked, true).expect("enable");
    let options = injected_prompt(&store, &skills, conv, Some(invoked));
    let prompt = options.system_prompt.expect("one-shot block expected");
    assert!(
        prompt.contains("Translate every reply to Polish."),
        "an enabled invoked skill attaches to its one request"
    );

    // …and the NEXT send without an invocation carries the index again —
    // translator is still enabled, but its content never leaks forward.
    let (_, _, mut next) = resolve_target(&store, conv).expect("target should resolve");
    apply_skill_injection(&store, &skills, &mut next, None, false).expect("next injection");
    let prompt = next.system_prompt.expect("the enabled set still indexes");
    assert!(
        prompt.contains("## Skills") && prompt.contains("- translator: translator does things"),
        "the index rides on"
    );
    assert!(
        !prompt.contains("Translate every reply"),
        "the one-shot content must not leak into the following request"
    );
}

#[test]
fn no_skills_in_play_leaves_the_system_prompt_untouched() {
    let dir = temp_dir("untouched");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");
    let conv = chat_ready_conversation(&store);

    // The UI-directives hint (issue #22) always rides on a request — the
    // assistant cannot trigger the rich elements without knowing the syntax.
    let options = injected_prompt(&store, &skills, conv, None);
    assert_eq!(
        options.system_prompt.as_deref(),
        Some(klepai_lib::commands::UI_DIRECTIVES_HINT),
        "no skills — only the UI hint rides along"
    );

    store
        .set_conversation_settings(conv, Some("You are terse."), None, None)
        .expect("settings should save");
    let options = injected_prompt(&store, &skills, conv, None);
    let prompt = options.system_prompt.expect("prompt expected");
    assert!(
        prompt.starts_with("You are terse.\n\n---\n\n")
            && prompt.ends_with(klepai_lib::commands::UI_DIRECTIVES_HINT),
        "the user prompt passes through first, the hint trails: {prompt}"
    );
}
