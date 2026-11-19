use std::any::{TypeId, type_name};

use crate::dependency::Closes;

/// What a route or resource needs, gathered once when it is added, so the app can check it before starting.
///
/// An extractor records its needs in [`FromRequest::require`](crate::FromRequest::require).
#[derive(Debug, Default)]
pub struct Requirements {
    states: Vec<StateType>,
    request_scope: RequestScope,
    // the innermost dependency being required that closes after the response
    closing_after_response: Option<&'static str>,
    scope_conflict: Option<ScopeConflict>,
}

// FastAPI refuses it too: the outer one would use the inner one after it closed
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScopeConflict {
    pub(crate) dependency: &'static str,
    pub(crate) needs: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StateType {
    pub(crate) id: TypeId,
    pub(crate) name: &'static str,
}

// each costs allocations per request, so only the routes whose extractors use them get them
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RequestScope {
    pub(crate) dependency_cache: bool,
    pub(crate) background_tasks: bool,
}

impl Requirements {
    pub(crate) fn add_state<T: 'static>(&mut self) {
        self.states.push(StateType {
            id: TypeId::of::<T>(),
            name: type_name::<T>(),
        });
    }

    pub(crate) fn cache_dependencies(&mut self) {
        self.request_scope.dependency_cache = true;
    }

    // returns what to restore when leaving the dependency
    pub(crate) fn enter_dependency<T>(&mut self, closes: Closes) -> Option<&'static str> {
        let enclosing = self.closing_after_response;
        match closes {
            Closes::AfterResponse => self.closing_after_response = Some(type_name::<T>()),
            Closes::BeforeResponse => {
                if let Some(dependency) = enclosing {
                    self.scope_conflict.get_or_insert(ScopeConflict {
                        dependency,
                        needs: type_name::<T>(),
                    });
                }
            }
            Closes::Never => {}
        }
        enclosing
    }

    pub(crate) fn leave_dependency(&mut self, enclosing: Option<&'static str>) {
        self.closing_after_response = enclosing;
    }

    pub(crate) fn scope_conflict(&self) -> Option<ScopeConflict> {
        self.scope_conflict
    }

    pub(crate) fn collect_background_tasks(&mut self) {
        self.request_scope.background_tasks = true;
    }

    pub(crate) fn first_missing_state(
        &self,
        available: impl Fn(TypeId) -> bool,
    ) -> Option<StateType> {
        self.states
            .iter()
            .copied()
            .find(|state| !available(state.id))
    }

    pub(crate) fn request_scope(&self) -> RequestScope {
        self.request_scope
    }
}
