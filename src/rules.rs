//! Validation rules (the PHP `ValidState` and `ValidTransition`), for `#[validate(..)]` on a
//! `#[laravel::input]` field or `Rule::custom(..)`.
//!
//! ```no_run
//! # use laravel::model::model;
//! use laravel::validation::{Rule, Rules};
//! use lifecycle_for_rust_laravel::{ValidState, ValidTransition};
//! # use lifecycle_for_rust_laravel::{Definition, LifecycleBuilder, LifecycleSubject, Lifecycles};
//! # #[model]
//! # pub struct Listing {
//! #     pub id: lifecycle_for_rust_laravel::SubjectKey,
//! #     pub status: Option<String>,
//! # }
//! # #[model]
//! # pub struct User {
//! #     pub id: i64,
//! # }
//! # pub struct ListingLifecycle;
//! # impl Definition for ListingLifecycle {
//! #     fn define(&self, lifecycle: &mut LifecycleBuilder) {
//! #         lifecycle.states(["draft", "active"]).initial("draft");
//! #     }
//! # }
//! # impl lifecycle_for_rust_laravel::SoftDeletable for Listing {}
//! # impl LifecycleSubject for Listing {
//! #     fn lifecycles(lifecycles: &mut Lifecycles) {
//! #         lifecycles.attach("status", &ListingLifecycle);
//! #     }
//! # }
//!
//! #[laravel::input]
//! #[validate(authenticated)]
//! pub struct ChangeStatus {
//!     #[validate(required, ValidState::of::<Listing>())]
//!     status: String,
//! }
//!
//! // A rule that needs the subject, built at runtime:
//! pub fn transition_rules(rules: Rules, listing: &Listing, user: &User) -> Rules {
//!     rules.field("transition", [Rule::custom(ValidTransition::of(listing).by(user))])
//! }
//! ```

use std::sync::Arc;

use laravel::model::Model;
use laravel::validation::{Field, RuleError, ValidationRule};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use package_toolkit_for_rust_laravel::translation;

use crate::NAMESPACE;
use crate::data::TransitionRequest;
use crate::definition::{CompiledDefinition, Definition, LifecycleBuilder};
use crate::error::LifecycleError;
use crate::subject::{self, LifecycleSubject};

#[derive(Debug, Clone)]
enum Source {
    Subject {
        morph: &'static str,
        lifecycle: Option<String>,
    },
    Definition(Arc<CompiledDefinition>),
}

/// The input is a state the lifecycle declares: for filters and forms.
#[derive(Debug, Clone)]
pub struct ValidState {
    source: Source,
}

impl ValidState {
    /// The first lifecycle of the registered subject type `M` (or the one [`on`](Self::on) names).
    #[must_use]
    pub fn of<M: LifecycleSubject>() -> Self {
        Self {
            source: Source::Subject {
                morph: M::META.morph,
                lifecycle: None,
            },
        }
    }

    /// The states of a definition, without a subject type.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::InvalidDefinition`] when the definition doesn't compile.
    pub fn of_definition(definition: &impl Definition) -> Result<Self, LifecycleError> {
        let mut builder = LifecycleBuilder::default();
        definition.define(&mut builder);
        let name = std::any::type_name_of_val(definition);
        Ok(Self {
            source: Source::Definition(Arc::new(CompiledDefinition::compile(name, &builder)?)),
        })
    }

    /// The lifecycle `attribute` of the subject type instead of its first one.
    #[must_use]
    pub fn on(mut self, attribute: impl Into<String>) -> Self {
        if let Source::Subject { lifecycle, .. } = &mut self.source {
            *lifecycle = Some(attribute.into());
        }
        self
    }

    async fn definition(&self) -> Result<Arc<CompiledDefinition>, LifecycleError> {
        match &self.source {
            Source::Definition(definition) => Ok(Arc::clone(definition)),
            Source::Subject { morph, lifecycle } => {
                let entry = subject::subjects().await?.get(morph)?;
                Ok(Arc::clone(entry.lifecycle(lifecycle.as_deref())?.1))
            }
        }
    }
}

impl ValidationRule for ValidState {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let definition = self.definition().await.map_err(laravel::Error::from)?;
        let declared = text(field).is_some_and(|value| definition.has_state(&value));
        if declared {
            return Ok(());
        }
        Err(field.reject(translation::trans(&format!("{NAMESPACE}::validation.valid_state"))))
    }
}

/// The input names a transition (or, with [`to_state`](Self::to_state), a target state) the
/// subject may take now: the full guard pipeline, actor rules included. A refusal becomes its
/// translated denial messages.
#[derive(Debug, Clone)]
pub struct ValidTransition {
    subject: ModelRef,
    lifecycle: Option<String>,
    actor: Option<ModelRef>,
    to_state: bool,
}

impl ValidTransition {
    /// Transitions of `subject`'s first lifecycle (or the one [`on`](Self::on) names).
    #[must_use]
    pub fn of<M>(subject: &M) -> Self
    where
        M: Model,
        M::Key: Into<RefKey>,
    {
        Self {
            subject: ModelRef::of(subject),
            lifecycle: None,
            actor: None,
            to_state: false,
        }
    }

    /// The lifecycle `attribute` instead of the first one.
    #[must_use]
    pub fn on(mut self, attribute: impl Into<String>) -> Self {
        self.lifecycle = Some(attribute.into());
        self
    }

    /// Checked for `actor` (its actor rules and guards).
    #[must_use]
    pub fn by<A>(mut self, actor: &A) -> Self
    where
        A: Model,
        A::Key: Into<RefKey>,
    {
        self.actor = Some(ModelRef::of(actor));
        self
    }

    /// The input is the state to move to, not a transition name.
    #[must_use]
    pub fn to_state(mut self) -> Self {
        self.to_state = true;
        self
    }
}

impl ValidationRule for ValidTransition {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let invalid = || field.reject(translation::trans(&format!("{NAMESPACE}::validation.valid_transition")));
        let value = if self.to_state {
            text(field)
        } else {
            field
                .value
                .and_then(|input| input.as_str())
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        };
        let Some(value) = value else {
            return Err(invalid());
        };
        let request = TransitionRequest {
            subject: Some(self.subject.clone()),
            lifecycle: self.lifecycle.clone(),
            transition: (!self.to_state).then(|| value.clone()),
            target: self.to_state.then_some(value),
            actor: self.actor.clone(),
            ..TransitionRequest::default()
        };
        let api = crate::lifecycle().await.map_err(laravel::Error::from)?;
        let decision = match api.check(request).await {
            Ok(decision) => decision,
            Err(LifecycleError::Framework(error)) => return Err(error.into()),
            Err(_) => return Err(invalid()),
        };
        if decision.allowed {
            return Ok(());
        }
        let messages: Vec<&str> = decision.denials.iter().map(|denial| denial.message.as_str()).collect();
        Err(RuleError::invalid(messages.join(" ")))
    }
}

/// The submitted text or number, as a state key.
fn text(field: &Field<'_>) -> Option<String> {
    let input = field.value?;
    input
        .as_str()
        .map(ToOwned::to_owned)
        .or_else(|| input.as_number().map(ToString::to_string))
}
