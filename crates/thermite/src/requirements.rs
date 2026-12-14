use std::any::{TypeId, type_name};
use std::mem;

use serde::de::DeserializeOwned;
use thermite_core::{Field, ParameterLocation, UnknownFields};

use crate::dependency::{Closes, RouteDependency};
use crate::extract::serde_field_names;
use crate::model::Model;

/// What a route or resource needs, gathered once when it is added, so the app can check it before starting.
///
/// An extractor records its needs in [`FromRequest::require`](crate::FromRequest::require).
#[derive(Debug, Default)]
pub struct Requirements {
    states: Vec<Through<StateType>>,
    request_scope: RequestScope,
    // the dependencies being required, the innermost last
    dependencies: Vec<TypeId>,
    // the innermost dependency being required that closes after the response
    closing_after_response: Option<&'static str>,
    scope_conflicts: Vec<Through<ScopeConflict>>,
    // those of the app, then of each router outermost first, then of the route, in the order added
    route_dependencies: Vec<RouteDependency>,
    // models forbidding unknown fields read from headers or cookies, which always ignore them
    header_or_cookie_models_forbidding_unknown: Vec<ParameterModel>,
    // a field a parameter model declares that its `Deserialize`, reading a struct, doesn't read
    unread_parameter_fields: Vec<UnreadField>,
}

#[derive(Debug, Clone)]
pub(crate) struct UnreadField {
    pub(crate) model: &'static str,
    pub(crate) location: ParameterLocation,
    pub(crate) field: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ParameterModel {
    pub(crate) model: &'static str,
    pub(crate) location: ParameterLocation,
}

// a need is gone when any dependency it comes through is overridden, since an override skips its Needs
#[derive(Debug)]
struct Through<T> {
    need: T,
    dependencies: Vec<TypeId>,
}

impl<T> Through<T> {
    fn needed(&self, overridden: &impl Fn(TypeId) -> bool) -> bool {
        !self.dependencies.iter().any(|&id| overridden(id))
    }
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
// each flag is set on its own, by the extractors that use what it sets up
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RequestScope {
    pub(crate) dependency_cache: bool,
    pub(crate) background_tasks: bool,
    pub(crate) security_scopes: bool,
    pub(crate) response_parts: bool,
    // the table `url_for` reads
    pub(crate) route_urls: bool,
}

impl Requirements {
    pub(crate) fn add_state<T: 'static>(&mut self) {
        self.states.push(Through {
            need: StateType {
                id: TypeId::of::<T>(),
                name: type_name::<T>(),
            },
            dependencies: self.dependencies.clone(),
        });
    }

    pub(crate) fn read_security_scopes(&mut self) {
        self.request_scope.security_scopes = true;
    }

    pub(crate) fn cache_dependencies(&mut self) {
        self.request_scope.dependency_cache = true;
    }

    // returns what to restore when leaving the dependency
    pub(crate) fn enter_dependency<T: 'static>(&mut self, closes: Closes) -> Option<&'static str> {
        let enclosing = self.closing_after_response;
        match closes {
            Closes::AfterResponse => self.closing_after_response = Some(type_name::<T>()),
            Closes::BeforeResponse => {
                if let Some(dependency) = enclosing {
                    // overriding the one closing before still leaves it closing before
                    self.scope_conflicts.push(Through {
                        need: ScopeConflict {
                            dependency,
                            needs: type_name::<T>(),
                        },
                        dependencies: self.dependencies.clone(),
                    });
                }
            }
            Closes::Never => {}
        }
        self.dependencies.push(TypeId::of::<T>());
        enclosing
    }

    pub(crate) fn leave_dependency(&mut self, enclosing: Option<&'static str>) {
        self.dependencies.pop();
        self.closing_after_response = enclosing;
    }

    pub(crate) fn scope_conflict(
        &self,
        overridden: impl Fn(TypeId) -> bool,
    ) -> Option<ScopeConflict> {
        self.scope_conflicts
            .iter()
            .find(|conflict| conflict.needed(&overridden))
            .map(|conflict| conflict.need)
    }

    pub(crate) fn read_parameter_model<T: Model + DeserializeOwned>(
        &mut self,
        location: ParameterLocation,
    ) {
        // the extractor reads by serde's names, so a field the model declares beyond them would go unread
        if let Some(names) = serde_field_names::<T>()
            && let Some(field) = T::fields()
                .iter()
                .map(Field::name)
                .find(|field| !names.contains(field))
        {
            self.unread_parameter_fields.push(UnreadField {
                model: type_name::<T>(),
                location,
                field: field.to_owned(),
            });
        }
        let ignores_unknown = matches!(
            location,
            ParameterLocation::Header | ParameterLocation::Cookie
        );
        let forbids_unknown = matches!(
            T::unknown_fields(),
            UnknownFields::Forbid | UnknownFields::DecoderForbids
        );
        if ignores_unknown && forbids_unknown {
            self.header_or_cookie_models_forbidding_unknown
                .push(ParameterModel {
                    model: type_name::<T>(),
                    location,
                });
        }
    }

    pub(crate) fn unread_parameter_field(&self) -> Option<&UnreadField> {
        self.unread_parameter_fields.first()
    }

    pub(crate) fn header_or_cookie_model_forbidding_unknown(&self) -> Option<ParameterModel> {
        self.header_or_cookie_models_forbidding_unknown
            .first()
            .copied()
    }

    pub(crate) fn collect_background_tasks(&mut self) {
        self.request_scope.background_tasks = true;
    }

    pub(crate) fn collect_response_parts(&mut self) {
        self.request_scope.response_parts = true;
    }

    pub(crate) fn first_missing_state(
        &self,
        available: impl Fn(TypeId) -> bool,
        overridden: impl Fn(TypeId) -> bool,
    ) -> Option<StateType> {
        self.states
            .iter()
            .filter(|state| state.needed(&overridden))
            .map(|state| state.need)
            .find(|state| !available(state.id))
    }

    pub(crate) fn add_route_dependency(&mut self, dependency: RouteDependency) {
        dependency.require(self);
        self.route_dependencies.push(dependency);
    }

    // a router's or the app's, which run before those already added
    pub(crate) fn add_route_dependencies_first(&mut self, dependencies: &[RouteDependency]) {
        for &dependency in dependencies {
            dependency.require(self);
        }
        self.route_dependencies
            .splice(0..0, dependencies.iter().copied());
    }

    pub(crate) fn take_route_dependencies(&mut self) -> Vec<RouteDependency> {
        mem::take(&mut self.route_dependencies)
    }

    pub(crate) fn request_scope(&self) -> RequestScope {
        self.request_scope
    }

    pub(crate) fn read_request_info(&mut self) {
        self.request_scope.route_urls = true;
    }
}
