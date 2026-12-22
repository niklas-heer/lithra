//! A project selects native tools without bringing in a kernel or a system SDK.
use super::{BTreeMap, BTreeSet, Build, Package, Plan, eval_export, valid_name};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Task {
    name: String,
    command: Vec<String>,
}

/// Evaluated development tools and explicit argument vectors for project tasks.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Dev {
    packages: Vec<String>,
    tasks: Vec<Task>,
}

impl Dev {
    /// Evaluate a single project file without opening a store.
    ///
    /// # Errors
    /// Invalid types, duplicate tools or tasks and empty commands are rejected.
    pub fn read(file: &Path) -> Result<Self, String> {
        let source = std::fs::read_to_string(file)
            .map_err(|e| format!("{}: {e}. Try lithra dev --init", file.display()))?;
        Self::parse(source).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Evaluate an in-memory project before committing an edit.
    ///
    /// # Errors
    /// Invalid types, duplicate tasks and empty commands are rejected.
    pub fn parse(source: String) -> Result<Self, String> {
        let json = eval_export(include_str!("dev.mr"), source, "dev", None)?;
        let dev: Self = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        let mut names = BTreeSet::new();
        for task in &dev.tasks {
            if !valid_name(&task.name)
                || !names.insert(&task.name)
                || task.command.first().is_none_or(String::is_empty)
            {
                return Err(format!("invalid or duplicate task {:?}", task.name));
            }
        }
        Ok(dev)
    }

    /// Create a temporary shell definition. The plan validates the selected names.
    #[must_use]
    pub const fn tools(packages: Vec<String>) -> Self {
        Self {
            packages,
            tasks: Vec::new(),
        }
    }

    /// Packages explicitly requested by the user, in source order.
    #[must_use]
    pub fn packages(&self) -> &[String] {
        &self.packages
    }

    /// Resolve all selected roots into one collision-checked toolkit.
    ///
    /// # Errors
    /// Rejects missing recipes, cycles, guest images and duplicate packages.
    pub fn plan(&self, recipes: Option<&Path>) -> Result<Plan, String> {
        let mut plan = Plan {
            format: 1,
            root: "dev".into(),
            packages: Vec::new(),
        };
        let mut names = BTreeSet::new();
        for name in &self.packages {
            if !names.insert(name) {
                return Err(format!("duplicate package {name}"));
            }
            plan.visit(name, recipes, &BTreeMap::new(), &mut vec!["dev".into()])?;
        }
        if plan
            .packages
            .iter()
            .any(|p| matches!(p.build, Build::Forge(_) | Build::Linux(_)))
        {
            return Err("select native packages for dev. Use lithra os dev for Linux".into());
        }
        plan.packages.push(Package {
            name: plan.root.clone(),
            version: "1".into(),
            dependencies: self.packages.clone(),
            build: Build::Toolkit,
        });
        plan.validate().map_err(|e| e.to_string())?;
        Ok(plan)
    }

    /// Task names in declaration order.
    pub fn tasks(&self) -> impl Iterator<Item = &str> {
        self.tasks.iter().map(|t| t.name.as_str())
    }

    /// Look up the exact executable and arguments declared for a task.
    ///
    /// # Errors
    /// Reports available tasks when the name is unknown.
    pub fn task(&self, name: &str) -> Result<&[String], String> {
        self.tasks
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.command.as_slice())
            .ok_or_else(|| {
                format!(
                    "unknown task {name:?}. Available tasks: {}",
                    self.tasks
                        .iter()
                        .map(|t| t.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
    }
}
