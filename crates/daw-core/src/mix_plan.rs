// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure contracts shared by the mixing and mastering tools (MF01).
//!
//! Planning stays in [`crate::mastering`]. These types only name, delegate and refuse.

use crate::mastering::{
    AppliedRecipe, MasteringRecipe, RecipePlan, RecipeTarget, apply_recipe, plan_recipe,
};
use crate::model::Project;

/// Number of stable tool IDs, MM01 to MM20.
pub const TOOL_COUNT: u8 = 20;

/// Why a request was refused. A refusal never changes the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownTool,
    WrongDestination,
    Incomplete,
    InvalidRange,
    InvalidSampleRate,
    /// The scan no longer describes the project or its input.
    Stale,
    Planner(String),
}

/// Stable tool identity. It is never a list or strip position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolId(u8);

impl ToolId {
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        let number = text
            .strip_prefix("MM")
            .filter(|digits| digits.len() == 2 && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|digits| digits.parse::<u8>().ok());
        match number {
            Some(number) if (1..=TOOL_COUNT).contains(&number) => Ok(Self(number)),
            _ => Err(Refusal::UnknownTool),
        }
    }

    pub fn label(self) -> String {
        format!("MM{:02}", self.0)
    }

    /// What the tool works on, from the manifest (rev 2). Naming an input here
    /// gives no write permission; only [`Tool::destinations`] does.
    pub fn scope(self) -> &'static str {
        SCOPES[usize::from(self.0 - 1)]
    }
}

/// Manifest scopes in ID order, MM01 first.
const SCOPES: [&str; TOOL_COUNT as usize] = [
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
];

/// Where a tool may write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Master,
    Bus,
    Track,
    Return,
    HardwareInput,
    StereoFile,
}

#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub id: ToolId,
    pub destinations: &'static [Destination],
    pub complete: bool,
}

impl Tool {
    /// MM01 and MM18 only inspect, as their manifest scopes say. They never write.
    pub fn inspect_only(&self) -> bool {
        matches!(self.id.0, 1 | 18)
    }

    /// An incomplete manifest admits nothing. A complete one admits a change
    /// only where it holds a grant and its brief writes or exports there.
    pub fn admit(&self, destination: Destination) -> Result<(), Refusal> {
        if !self.complete {
            return Err(Refusal::Incomplete);
        }
        let (access, targets) = self.intended();
        if self.inspect_only()
            || !matches!(access, Access::Write | Access::Export)
            || !targets.contains(&destination)
            || !self.destinations.contains(&destination)
        {
            return Err(Refusal::WrongDestination);
        }
        Ok(())
    }
}

/// What a tool means to do with a target. Listing an intent grants nothing:
/// `Tool::destinations` holds the grants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Write,
    Inspect,
    Monitor,
    Export,
}

impl Tool {
    /// The intended targets from each tool's brief. Hardware is only ever
    /// inspected. Finer limits, such as bass only or never the key, belong to
    /// the tool that implements them and are not checked here.
    pub fn intended(&self) -> (Access, &'static [Destination]) {
        use Destination::{Bus, HardwareInput, Master, Return, StereoFile, Track};
        match self.id.0 {
            1 => (Access::Inspect, &[Master, StereoFile]),
            2 => (Access::Export, &[StereoFile]),
            3 | 5 | 6 | 8 | 9 | 11 | 13 | 15 | 20 => (Access::Write, &[Track, Bus]),
            4 | 16 | 19 => (Access::Write, &[Track]),
            7 => (Access::Monitor, &[Track, Bus, Return, Master]),
            10 => (Access::Write, &[Master, Bus]),
            12 => (Access::Write, &[Track, Return]),
            14 => (Access::Write, &[Bus]),
            17 => (Access::Write, &[Track, Bus, Return]),
            18 => (Access::Inspect, &[HardwareInput]),
            _ => (Access::Inspect, &[]),
        }
    }
}

/// Every stable ID. No destination is granted yet, so every tool is incomplete.
pub fn registry() -> impl Iterator<Item = Tool> {
    (1..=TOOL_COUNT).map(|number| Tool {
        id: ToolId(number),
        destinations: &[],
        complete: false,
    })
}

/// The tools a surface may list.
pub fn displayed() -> impl Iterator<Item = Tool> {
    registry().filter(|tool| tool.complete)
}

/// What a scan covers and an edit may write: a stable target and an optional
/// region as (first frame, frame count), the units of the mastering assistant's
/// fingerprint. A strip position is never a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    target: RecipeTarget,
    region: Option<(u64, u64)>,
}

impl Scope {
    pub fn new(target: RecipeTarget, region: Option<(u64, u64)>) -> Result<Self, Refusal> {
        if region.is_some_and(|(start, frames)| frames == 0 || start.checked_add(frames).is_none())
        {
            return Err(Refusal::InvalidRange);
        }
        Ok(Self { target, region })
    }

    pub fn target(self) -> RecipeTarget {
        self.target
    }

    pub fn region(self) -> Option<(u64, u64)> {
        self.region
    }
}

/// Identity of one scan. A result is stale when any component differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanKey {
    pub scope: Scope,
    pub content: u64,
    sample_rate: std::num::NonZeroU32,
}

impl ScanKey {
    /// A scan needs a positive sample rate in Hz.
    pub fn new(scope: Scope, content: u64, sample_rate: u32) -> Result<Self, Refusal> {
        let sample_rate =
            std::num::NonZeroU32::new(sample_rate).ok_or(Refusal::InvalidSampleRate)?;
        Ok(Self {
            scope,
            content,
            sample_rate,
        })
    }

    pub fn sample_rate(self) -> u32 {
        self.sample_rate.get()
    }
}

/// Plan a recipe with the existing planner.
pub fn plan(
    project: &Project,
    target: RecipeTarget,
    recipe: MasteringRecipe,
    replace_limiters: bool,
) -> Result<RecipePlan, Refusal> {
    plan_recipe(project, target, recipe, replace_limiters).map_err(Refusal::Planner)
}

/// A change to a project. Each variant delegates to the service that owns it.
#[derive(Clone, Copy, Debug)]
pub enum Edit {
    Recipe {
        target: RecipeTarget,
        recipe: MasteringRecipe,
        replace_limiters: bool,
    },
}

/// What an applied edit changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Recipe(AppliedRecipe),
}

/// Apply an edit with the existing service. The caller records the undo step.
/// A refusal leaves the project untouched.
pub fn apply(project: &mut Project, edit: Edit) -> Result<Outcome, Refusal> {
    match edit {
        Edit::Recipe {
            target,
            recipe,
            replace_limiters,
        } => apply_recipe(project, target, recipe, replace_limiters)
            .map(Outcome::Recipe)
            .map_err(Refusal::Planner),
    }
}

/// A planned edit tied to the scan it came from. Only [`Plan::new`] builds
/// one, so callers cannot swap the edit after it was previewed.
#[derive(Clone, Debug)]
pub struct Plan {
    key: ScanKey,
    edit: Edit,
    preview: RecipePlan,
}

impl Plan {
    /// The scan this plan came from.
    pub fn key(&self) -> &ScanKey {
        &self.key
    }

    /// The edit that [`Plan::apply`] makes.
    pub fn edit(&self) -> Edit {
        self.edit
    }

    /// What the planner said the edit would do.
    pub fn preview(&self) -> &RecipePlan {
        &self.preview
    }

    /// Plan `edit` for the scan named by `key`. Nothing is changed.
    pub fn new(project: &Project, key: ScanKey, edit: Edit) -> Result<Self, Refusal> {
        let Edit::Recipe {
            target,
            recipe,
            replace_limiters,
        } = edit;
        if key.scope.target() != target {
            return Err(Refusal::WrongDestination);
        }
        let preview = plan(project, target, recipe, replace_limiters)?;
        Ok(Self { key, edit, preview })
    }

    /// Apply only while `current` still matches the scanned key and the planner
    /// still gives the previewed plan. A refusal leaves the project untouched.
    pub fn apply(&self, project: &mut Project, current: ScanKey) -> Result<Outcome, Refusal> {
        if current != self.key {
            return Err(Refusal::Stale);
        }
        if Self::new(project, current, self.edit)?.preview != self.preview {
            return Err(Refusal::Stale);
        }
        apply(project, self.edit)
    }
}

#[cfg(test)]
#[path = "mix_plan_tests.rs"]
mod tests;
