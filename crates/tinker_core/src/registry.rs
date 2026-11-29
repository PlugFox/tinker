//! A registry shared by frontends, ordered by command path.

use std::any::type_name;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::check::DynCheck;
use crate::{Check, Command, Ctx, DynCommand, Error, Group, Program, path};

struct Entry {
    command: Registered,
    type_name: &'static str,
}

enum Registered {
    Command(Box<dyn DynCommand>),
    Checker(Arc<dyn DynCheck>),
}

impl Registered {
    fn as_command(&self) -> &dyn DynCommand {
        match self {
            Self::Command(command) => command.as_ref(),
            Self::Checker(checker) => checker.as_ref(),
        }
    }
}

pub struct Registry {
    groups: &'static [Group],
    entries: Vec<Entry>,
    programs: BTreeMap<&'static str, &'static Program>,
}

impl Registry {
    #[must_use]
    pub fn new(groups: &'static [Group]) -> Self {
        Self {
            groups,
            entries: Vec::new(),
            programs: BTreeMap::new(),
        }
    }

    /// Register a command at its metadata path.
    ///
    /// # Panics
    ///
    /// Panics if the path is invalid, clashes with another command, has an undescribed group,
    /// or names an undeclared external program.
    pub fn add<C: Command>(&mut self, command: C) {
        self.add_command::<C>(Registered::Command(Box::new(command)));
    }

    /// Register a command for ordinary dispatch and for the aggregate check.
    ///
    /// # Panics
    ///
    /// Panics under the same conditions as [`Self::add`].
    pub fn add_check<C: Check>(&mut self, command: C) {
        self.add_command::<C>(Registered::Checker(Arc::new(command)));
    }

    fn add_command<C: Command>(&mut self, command: Registered) {
        let path = C::META.path;
        assert!(
            path::is_valid(path),
            "invalid command path {:?}",
            path.join(" ")
        );

        let type_name = type_name::<C>();
        for id in C::META.programs {
            // Mutant (`mutant_program_undeclared_accepted`): a program ID needs no declaration.
            assert!(
                cfg!(mutant = "mutant_program_undeclared_accepted")
                    || self.programs.contains_key(id),
                "command {:?} names undeclared program `{id}`",
                path.join(" ")
            );
        }
        let index = match self.search(path) {
            // Mutant (`mutant_core_duplicate_path_accepted`): keep the second command.
            Ok(index) if cfg!(mutant = "mutant_core_duplicate_path_accepted") => {
                self.entries[index] = Entry { command, type_name };
                return;
            }
            Ok(index) => panic!(
                "duplicate command path {:?}: {} and {type_name}",
                path.join(" "),
                self.entries[index].type_name,
            ),
            Err(index) => index,
        };
        for entry in &self.entries {
            let other = entry.command.as_command().meta().path;
            // Mutant (`mutant_core_prefix_path_accepted`): allow a command to also be a group.
            assert!(
                cfg!(mutant = "mutant_core_prefix_path_accepted")
                    || !(other.starts_with(path) || path.starts_with(other)),
                "command path {:?} ({type_name}) clashes with {:?} ({})",
                path.join(" "),
                other.join(" "),
                entry.type_name,
            );
        }
        for length in 1..path.len() {
            let group = &path[..length];
            // Mutant (`mutant_core_group_unchecked`): allow a group without a description.
            assert!(
                cfg!(mutant = "mutant_core_group_unchecked")
                    || self.groups.iter().any(|entry| entry.path == group),
                "command path {:?} has no group description for {:?}",
                path.join(" "),
                group.join(" "),
            );
        }
        self.entries.insert(index, Entry { command, type_name });
    }

    /// Declare an external program before registering commands that name it.
    ///
    /// # Panics
    ///
    /// Panics if a program with the same ID has a different declaration.
    pub fn add_program(&mut self, program: &'static Program) {
        assert_eq!(
            *self.programs.entry(program.id).or_insert(program),
            program,
            "conflicting declarations for program `{}`",
            program.id
        );
    }

    /// Build a context with the registered commands, checkers, and program declarations.
    ///
    /// # Errors
    ///
    /// Returns an error if the workspace root cannot be made absolute.
    pub fn context(&self, root: impl AsRef<Path>) -> Result<Ctx, Error> {
        self.context_with_program_path(root, std::env::var_os("PATH"))
    }

    pub(crate) fn context_with_program_path(
        &self,
        root: impl AsRef<Path>,
        program_path: Option<OsString>,
    ) -> Result<Ctx, Error> {
        let checkers = self
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Registered::Command(_) => None,
                Registered::Checker(checker) => Some(Arc::clone(checker)),
            })
            .collect();
        Ctx::with_registry(
            root,
            self.iter().map(DynCommand::meta).collect(),
            checkers,
            self.programs.values().copied().collect(),
            program_path,
        )
    }

    #[must_use]
    pub fn get(&self, path: &[&str]) -> Option<&dyn DynCommand> {
        self.search(path)
            .ok()
            .map(|index| self.entries[index].command.as_command())
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &dyn DynCommand> {
        self.entries.iter().map(|entry| entry.command.as_command())
    }

    #[must_use]
    pub fn groups(&self) -> &'static [Group] {
        self.groups
    }

    fn search(&self, path: &[&str]) -> Result<usize, usize> {
        self.entries
            .binary_search_by(|entry| entry.command.as_command().meta().path.cmp(path))
    }
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let paths: Vec<_> = self.iter().map(|command| command.meta().path).collect();
        f.debug_struct("Registry")
            .field("groups", &self.groups)
            .field("paths", &paths)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use crate::GROUPS;
    use crate::test_support::{DUPLICATE, FIXTURE_PROGRAM, LEAF, MISSING_GROUP, SVG, TestCommand};

    use super::Registry;

    #[test]
    #[should_panic(expected = "duplicate command path \"svg check\"")]
    fn a_second_command_with_the_same_path_is_refused() {
        let mut registry = Registry::new(GROUPS);
        registry.add_program(&FIXTURE_PROGRAM);
        registry.add(TestCommand::<SVG>::default());
        registry.add(TestCommand::<DUPLICATE>::default());
    }

    #[test]
    fn a_command_path_inside_another_is_refused() {
        for shorter_first in [false, true] {
            let result = std::panic::catch_unwind(|| {
                let mut registry = Registry::new(GROUPS);
                registry.add_program(&FIXTURE_PROGRAM);
                if shorter_first {
                    registry.add(TestCommand::<LEAF>::default());
                    registry.add(TestCommand::<SVG>::default());
                } else {
                    registry.add(TestCommand::<SVG>::default());
                    registry.add(TestCommand::<LEAF>::default());
                }
            });
            let error = result.expect_err("accepted a command with a conflicting prefix");
            let message = error
                .downcast_ref::<String>()
                .expect("expected a panic message");
            assert!(
                message.contains("\"svg\"") && message.contains("\"svg check\""),
                "{message}"
            );
        }
    }

    #[test]
    #[should_panic(
        expected = "command path \"nowhere generate x\" has no group description for \"nowhere\""
    )]
    fn an_inner_node_without_a_description_is_refused() {
        let mut registry = Registry::new(GROUPS);
        registry.add(TestCommand::<MISSING_GROUP>::default());
    }
}
