// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn mix_mf01_registry_has_20_unique_stable_ids() {
    let labels: Vec<String> = registry().map(|tool| tool.id.label()).collect();
    assert_eq!(labels.len(), 20);
    for (index, label) in labels.iter().enumerate() {
        assert_eq!(label, &format!("MM{:02}", index + 1));
        assert_eq!(ToolId::parse(label).map(ToolId::label), Ok(label.clone()));
    }
}

#[test]
fn mix_mf01_registry_refuses_unknown_id_and_wrong_destination() {
    for text in ["MM00", "MM21", "MM1", "MM001", "MM+1", "mm01", "3", ""] {
        assert_eq!(ToolId::parse(text), Err(Refusal::UnknownTool), "{text}");
    }
    let tool = Tool {
        id: ToolId(3),
        destinations: &[Destination::Track],
        complete: true,
    };
    assert_eq!(tool.admit(Destination::Track), Ok(()));
    // MM03 writes buses, but this manifest does not grant one.
    assert_eq!(tool.admit(Destination::Bus), Err(Refusal::WrongDestination));
    // A grant cannot widen the brief: MM03 never writes the master.
    let widened = Tool {
        id: ToolId(3),
        destinations: &[Destination::Master],
        complete: true,
    };
    assert_eq!(
        widened.admit(Destination::Master),
        Err(Refusal::WrongDestination)
    );
}

#[test]
fn mix_mf01_inspect_only_tools_never_admit_a_write() {
    let inspect: Vec<String> = registry()
        .filter(|tool| tool.inspect_only())
        .map(|tool| tool.id.label())
        .collect();
    assert_eq!(inspect, ["MM01", "MM18"]);
    for id in [1, 18] {
        // Even a complete manifest that lists a destination grants no write.
        let tool = Tool {
            id: ToolId(id),
            destinations: &[Destination::Master, Destination::HardwareInput],
            complete: true,
        };
        for destination in [Destination::Master, Destination::HardwareInput] {
            assert_eq!(tool.admit(destination), Err(Refusal::WrongDestination));
        }
    }
}

#[test]
fn mix_mf01_manifest_scopes_grant_no_write_permission() {
    let scopes: Vec<&str> = registry().map(|tool| tool.id.scope()).collect();
    assert_eq!(
        scopes,
        [
            "master/exported file inspect",
            "master/stereo file deliver",
            "track/group/linked inputs",
            "lead track (backing reference)",
            "track/group focus pair",
            "master/group source opt-in",
            "track/group/return/master monitor",
            "group/selected siblings",
            "same routes two ranges",
            "master/group local reference",
            "bass track/bus kick key",
            "FX return/dry source send",
            "drum track/percussion group",
            "instrument group/mix bus",
            "vocal track/group",
            "sibling track pair",
            "instrument/group/return",
            "armed hardware input inspect",
            "recording pair",
            "track/group",
        ]
    );
    for tool in registry() {
        assert!(tool.destinations.is_empty() && !tool.complete);
    }
}

#[test]
fn mix_mf01_plan_refuses_scope_for_another_target() {
    let project = recipe_project();
    let key = ScanKey {
        scope: Scope::new(RecipeTarget::Track(7), None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = Edit::Recipe {
        target: RecipeTarget::Master,
        recipe: MasteringRecipe::CleanFinish,
        replace_limiters: false,
    };
    assert_eq!(
        Plan::new(&project, key, edit).err(),
        Some(Refusal::WrongDestination)
    );
}

#[test]
fn mix_mf01_complete_copies_admit_only_intended_write_targets() {
    use Destination::{Bus, HardwareInput, Master, Return, StereoFile, Track};
    let all: &'static [Destination] = &[Master, Bus, Track, Return, HardwareInput, StereoFile];
    // One row for each ID, in order. Inspect and monitor tools admit nothing.
    let writable: [&[Destination]; 20] = [
        &[],
        &[StereoFile],
        &[Track, Bus],
        &[Track],
        &[Track, Bus],
        &[Track, Bus],
        &[],
        &[Track, Bus],
        &[Track, Bus],
        &[Master, Bus],
        &[Track, Bus],
        &[Track, Return],
        &[Track, Bus],
        &[Bus],
        &[Track, Bus],
        &[Track],
        &[Track, Bus, Return],
        &[],
        &[Track],
        &[Track, Bus],
    ];
    assert_eq!(registry().count(), writable.len());
    for (shipped, expected) in registry().zip(writable) {
        let id = shipped.id;
        for destination in all.iter().copied() {
            let wanted = if expected.contains(&destination) {
                Ok(())
            } else {
                Err(Refusal::WrongDestination)
            };
            for destinations in [all, shipped.intended().1] {
                let copy = Tool {
                    id,
                    destinations,
                    complete: true,
                };
                assert_eq!(copy.admit(destination), wanted, "{} {destination:?}", id.0);
            }
            let ungranted = Tool {
                id,
                destinations: &[],
                complete: true,
            };
            assert_eq!(ungranted.admit(destination), Err(Refusal::WrongDestination));
            assert_eq!(shipped.admit(destination), Err(Refusal::Incomplete));
        }
    }
}

#[test]
fn mix_mf01_incomplete_tools_are_not_displayed() {
    assert_eq!(displayed().count(), 0);
    for tool in registry() {
        assert_eq!(tool.admit(Destination::Master), Err(Refusal::Incomplete));
    }
}

#[test]
fn mix_mf01_scope_refuses_empty_and_overflowing_regions() {
    for region in [(0, 0), (4, 0), (u64::MAX, 1)] {
        assert_eq!(
            Scope::new(RecipeTarget::Master, Some(region)),
            Err(Refusal::InvalidRange),
            "{region:?}"
        );
    }
    let target = RecipeTarget::Track(7);
    let scope = Scope::new(target, Some((0, 4))).expect("valid scope");
    assert_eq!(scope.region(), Some((0, 4)));
    assert_eq!(scope.target(), target);
}

#[test]
fn mix_mf01_scan_key_changes_with_each_component() {
    let scope = |target, range| Scope::new(target, range).expect("valid scope");
    let key = ScanKey {
        scope: scope(RecipeTarget::Track(7), None),
        content: 1,
        sample_rate: 48_000,
    };
    for other in [
        ScanKey {
            scope: scope(RecipeTarget::Track(8), None),
            ..key
        },
        ScanKey {
            scope: scope(RecipeTarget::Track(7), Some((0, 4))),
            ..key
        },
        ScanKey { content: 2, ..key },
        ScanKey {
            sample_rate: 44_100,
            ..key
        },
    ] {
        assert_ne!(other, key);
    }
}

#[test]
fn mix_mf01_plan_with_changed_key_is_refused() {
    let recipe = MasteringRecipe::CleanFinish;
    let target = RecipeTarget::Master;
    let mut project = recipe_project();
    let scope = |target, region| Scope::new(target, region).expect("valid scope");
    let key = ScanKey {
        scope: scope(target, None),
        content: 1,
        sample_rate: 48_000,
    };
    let planned = Plan {
        key,
        edit: Edit::Recipe {
            target,
            recipe,
            replace_limiters: false,
        },
        preview: plan(&project, target, recipe, false).expect("plan"),
    };
    let before = serde_json::to_vec(&project).expect("serialize");
    for current in [
        ScanKey {
            scope: scope(RecipeTarget::Track(1), None),
            ..key
        },
        ScanKey {
            scope: scope(target, Some((0, 4))),
            ..key
        },
        ScanKey { content: 2, ..key },
        ScanKey {
            sample_rate: 44_100,
            ..key
        },
    ] {
        assert!(matches!(
            planned.apply(&mut project, current),
            Err(Refusal::Stale)
        ));
        assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
    }
    assert!(matches!(
        planned.apply(&mut project, key),
        Ok(Outcome::Recipe(_))
    ));
    assert_ne!(serde_json::to_vec(&project).expect("serialize"), before);
}

#[test]
fn mix_mf01_plan_altered_after_preview_is_refused() {
    let mut project = recipe_project();
    let key = ScanKey {
        scope: Scope::new(RecipeTarget::Master, None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = |target, recipe| Edit::Recipe {
        target,
        recipe,
        replace_limiters: false,
    };
    let previewed = edit(RecipeTarget::Master, MasteringRecipe::CleanFinish);
    let before = serde_json::to_vec(&project).expect("serialize");
    for altered in [
        edit(RecipeTarget::Track(1), MasteringRecipe::CleanFinish),
        edit(RecipeTarget::Master, MasteringRecipe::DrumGlue),
    ] {
        let mut planned = Plan::new(&project, key, previewed).expect("plan");
        planned.edit = altered;
        assert!(planned.apply(&mut project, key).is_err());
        assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
    }
    let planned = Plan::new(&project, key, previewed).expect("plan");
    assert!(planned.apply(&mut project, key).is_ok());
}

#[test]
fn mix_mf01_changed_project_with_same_key_is_stale() {
    let mut project = recipe_project();
    let key = ScanKey {
        scope: Scope::new(RecipeTarget::Track(1), None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = Edit::Recipe {
        target: RecipeTarget::Track(1),
        recipe: MasteringRecipe::DrumGlue,
        replace_limiters: false,
    };
    let planned = Plan::new(&project, key, edit).expect("plan");
    // The chain changes under the preview; the caller's key does not.
    let other = Plan::new(&project, key, edit).expect("plan");
    other.apply(&mut project, key).expect("apply");
    let before = serde_json::to_vec(&project).expect("serialize");
    assert!(matches!(
        planned.apply(&mut project, key),
        Err(Refusal::Stale)
    ));
    assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
    // The same edit still fits when it is planned again.
    let fresh = Plan::new(&project, key, edit).expect("plan");
    assert!(fresh.apply(&mut project, key).is_ok());
}

#[test]
fn mix_mf01_reordered_tracks_keep_the_planned_owner() {
    let mut project = recipe_project();
    project
        .tracks
        .push(crate::Track::new(2, "Bass", crate::TrackKind::Midi));
    let target = RecipeTarget::Track(1);
    let key = ScanKey {
        scope: Scope::new(target, None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = Edit::Recipe {
        target,
        recipe: MasteringRecipe::DrumGlue,
        replace_limiters: false,
    };
    let planned = Plan::new(&project, key, edit).expect("plan");
    project.tracks.swap(0, 1);
    let bytes = |track: &crate::Track| serde_json::to_vec(track).expect("serialize");
    let other = bytes(&project.tracks[0]);
    let owner = bytes(&project.tracks[1]);
    planned.apply(&mut project, key).expect("apply");
    assert_eq!(bytes(&project.tracks[0]), other);
    assert_ne!(bytes(&project.tracks[1]), owner);
}

fn recipe_project() -> Project {
    let mut project = Project::new("recipe test", crate::Tempo::default());
    let mut track = crate::Track::new(1, "Synth", crate::TrackKind::Midi);
    track.volume = 0.5;
    project.tracks.push(track);
    project
}

#[test]
fn mix_mf01_plan_adapter_matches_apply_recipe() {
    let recipe = MasteringRecipe::CleanFinish;
    let target = RecipeTarget::Master;
    let base = recipe_project();
    let preview = plan(&base, target, recipe, false);
    let mut adapted = base.clone();
    let mut direct = base.clone();
    let edit = Edit::Recipe {
        target,
        recipe,
        replace_limiters: false,
    };
    let Ok(Outcome::Recipe(adapted_applied)) = apply(&mut adapted, edit) else {
        panic!("adapter apply");
    };
    let applied = apply_recipe(&mut direct, target, recipe, false).expect("direct apply");
    assert_eq!(adapted_applied.plan, applied.plan);
    assert_eq!(preview.as_ref(), Ok(&applied.plan));
    assert_eq!(adapted_applied.module_ids.len(), applied.module_ids.len());
    let mut ids = std::collections::HashSet::new();
    assert!(
        adapted_applied
            .module_ids
            .iter()
            .all(|id| *id != 0 && ids.insert(*id))
    );
    // Each apply allocates its own device IDs, so only those are normalized.
    for (new_id, direct_id) in adapted_applied.module_ids.iter().zip(&applied.module_ids) {
        let effect = adapted
            .master
            .effects
            .iter_mut()
            .find(|effect| effect.uid == *new_id)
            .expect("inserted module");
        effect.uid = *direct_id;
    }
    let bytes = |project: &Project| serde_json::to_vec(project).expect("serialize");
    assert_eq!(bytes(&adapted), bytes(&direct));
    assert_ne!(bytes(&adapted), bytes(&base));
}

#[test]
fn mix_mf01_missing_track_refusal_leaves_project_untouched() {
    let mut project = recipe_project();
    let before = serde_json::to_vec(&project).expect("serialize");
    let edit = Edit::Recipe {
        target: RecipeTarget::Track(99),
        recipe: MasteringRecipe::CleanFinish,
        replace_limiters: false,
    };
    assert!(matches!(
        apply(&mut project, edit),
        Err(Refusal::Planner(_))
    ));
    assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
}

#[test]
fn mix_mf01_legacy_mixed_plugins_reopen_unchanged() {
    let mut project = recipe_project();
    let id = project.tracks[0].id;
    project.tracks[0].kind = crate::TrackKind::Audio;
    let insert = crate::ClapLiveInsert {
        uid: 0,
        bundle: "test.clap".into(),
        class_id: "test.class".into(),
        enabled: false,
        state: Some(
            crate::plugin_state::PluginStateBlob::from_bytes(
                "clap",
                "test.class",
                48_000,
                &[1, 2, 3],
            )
            .expect("state"),
        ),
        last_touched: Some(3),
        sidechain: None,
    };
    project.tracks[0].live_inserts.push(insert.clone());
    apply_recipe(
        &mut project,
        RecipeTarget::Track(id),
        MasteringRecipe::DrumGlue,
        false,
    )
    .expect("built-in effects");
    let mut legacy = serde_json::to_value(&project).expect("serialize");
    legacy["schema_version"] = 3.into();
    let track = legacy["tracks"][0].as_object_mut().expect("track");
    track.remove("device_chain");
    // A legacy insert has no saved ID, even if the apply assigned one.
    legacy["tracks"][0]["live_inserts"][0]
        .as_object_mut()
        .expect("insert")
        .remove("uid");
    let effects = legacy["tracks"][0]["effects"].clone();
    assert!(effects.as_array().is_some_and(|list| !list.is_empty()));

    let load = |value: &serde_json::Value| {
        let bytes = serde_json::to_vec(value).expect("serialize");
        crate::migrate::load_project_bytes(&bytes).expect("load")
    };
    let first = load(&legacy);
    assert!(first.read_only.is_none());
    let expected = crate::ClapLiveInsert {
        uid: crate::model::legacy_insert_uid(id, 0),
        ..insert
    };
    assert_eq!(first.project.tracks[0].live_inserts, vec![expected]);
    let order = |track: &crate::model::Track| {
        serde_json::to_value(track.resolved_device_chain()).expect("serialize")
    };
    let mut unsaved = project.tracks[0].clone();
    unsaved.device_chain = None;
    unsaved.live_inserts[0].uid = crate::model::legacy_insert_uid(id, 0);
    assert_eq!(order(&first.project.tracks[0]), order(&unsaved));
    let saved = serde_json::to_value(&first.project).expect("serialize");
    assert_eq!(saved["tracks"][0]["effects"], effects);
    let second = load(&saved);
    assert_eq!(
        serde_json::to_value(&second.project).expect("serialize"),
        saved
    );
}

#[test]
fn mix_mf01_removed_track_after_planning_is_refused() {
    let mut project = recipe_project();
    let target = RecipeTarget::Track(project.tracks[0].id);
    let key = ScanKey {
        scope: Scope::new(target, None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = Edit::Recipe {
        target,
        recipe: MasteringRecipe::DrumGlue,
        replace_limiters: false,
    };
    let planned = Plan::new(&project, key, edit).expect("plan");
    project.tracks.remove(0);
    let before = serde_json::to_vec(&project).expect("serialize");
    let refused = planned.apply(&mut project, key);
    assert!(matches!(refused, Err(Refusal::Planner(_))));
    assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
}

#[test]
fn mix_mf01_master_capacity_and_reorder_after_planning() {
    let recipe = MasteringRecipe::CleanFinish;
    let target = RecipeTarget::Master;
    let edit = Edit::Recipe {
        target,
        recipe,
        replace_limiters: false,
    };
    let mut probe = recipe_project();
    let Ok(Outcome::Recipe(applied)) = apply(&mut probe, edit) else {
        panic!("probe apply");
    };
    let added = applied.module_ids.len();
    let filler = probe.master.effects[0].clone();
    let master_with = |count: usize| {
        let mut project = recipe_project();
        for uid in (10_000..).take(count) {
            let mut effect = filler.clone();
            effect.uid = uid;
            project.master.effects.push(effect);
        }
        project
    };
    let bytes = |project: &Project| serde_json::to_vec(project).expect("serialize");
    let room = (0..1024)
        .take_while(|&count| plan(&master_with(count), target, recipe, false).is_ok())
        .last()
        .expect("an empty master has room");
    assert!((2..1023).contains(&room));

    // One slot short of the recipe, then completely full.
    for count in [room + 1, room + added] {
        let mut project = master_with(count);
        let before = bytes(&project);
        assert!(matches!(
            apply(&mut project, edit),
            Err(Refusal::Planner(_))
        ));
        assert_eq!(bytes(&project), before);
    }

    let mut exact = master_with(room);
    assert!(matches!(apply(&mut exact, edit), Ok(Outcome::Recipe(_))));
    assert_eq!(exact.master.effects.len(), room + added);

    // A master that filled up after planning is refused at apply.
    let key = ScanKey {
        scope: Scope::new(target, None).expect("valid scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let planned = Plan::new(&master_with(room), key, edit).expect("plan");
    let mut grown = master_with(room + 1);
    let before = bytes(&grown);
    assert!(matches!(
        planned.apply(&mut grown, key),
        Err(Refusal::Planner(_))
    ));
    assert_eq!(bytes(&grown), before);

    // A reorder changes the scanned content, so the old plan is stale.
    let mut reordered = master_with(2);
    let planned = Plan::new(&reordered, key, edit).expect("plan");
    reordered.master.effects.swap(0, 1);
    let current = ScanKey { content: 2, ..key };
    let before = bytes(&reordered);
    assert!(matches!(
        planned.apply(&mut reordered, current),
        Err(Refusal::Stale)
    ));
    assert_eq!(bytes(&reordered), before);

    // A fresh plan keeps the user's new order and adds after it.
    let replanned = Plan::new(&reordered, current, edit).expect("replan");
    assert!(replanned.apply(&mut reordered, current).is_ok());
    let kept: Vec<_> = reordered
        .master
        .effects
        .iter()
        .take(2)
        .map(|e| e.uid)
        .collect();
    assert_eq!(kept, [10_001, 10_000]);
}

#[test]
fn mix_mf01_removed_limiter_cannot_redirect_replacement() {
    let mut project = recipe_project();
    let mut limiter = crate::BuiltinEffect::new(crate::BuiltinEffectKind::Limiter);
    limiter.uid = 7_001;
    project.master.effects.push(limiter.clone());
    let target = RecipeTarget::Master;
    let key = ScanKey {
        scope: Scope::new(target, None).expect("master scope"),
        content: 1,
        sample_rate: 48_000,
    };
    let edit = Edit::Recipe {
        target,
        recipe: MasteringRecipe::CleanFinish,
        replace_limiters: true,
    };
    let plan = Plan::new(&project, key, edit).expect("replace the original limiter");
    assert_eq!(plan.preview().removed_uids, [7_001]);

    // Same slot and settings, different owner. Even if the caller misses
    // this edit, its old approval must not remove the replacement device.
    limiter.uid = 7_002;
    project.master.effects[0] = limiter;
    let before = serde_json::to_vec(&project).expect("snapshot");
    assert!(matches!(plan.apply(&mut project, key), Err(Refusal::Stale)));
    assert_eq!(serde_json::to_vec(&project).expect("snapshot"), before);
    let fresh = Plan::new(&project, key, edit).expect("replan");
    assert_eq!(fresh.preview().removed_uids, [7_002]);
    fresh
        .apply(&mut project, key)
        .expect("approved replacement");
}
