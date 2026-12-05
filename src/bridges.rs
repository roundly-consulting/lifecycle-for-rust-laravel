//! Optional bridges to other Roundly crates (the PHP `Bridges/`).

#[cfg(feature = "teams")]
pub(crate) mod teams {
    //! teams-for-rust-laravel (feature `teams`, the PHP `Bridges\Teams\TeamsSubjectContext`): a
    //! subject registered as team-scoped is acted on inside its own team's context, so a
    //! console sweep or a queued job writes to it as that team. The previous context comes back
    //! on [`leave`](RestoresSubjectContext::leave), failures included. A subject whose team was
    //! deleted (or never stored) is refused with `SubjectContextUnavailable`; every other
    //! subject runs as it is.

    use package_toolkit_for_rust_laravel::async_trait;
    use serde_json::Value;
    use teams_for_rust_laravel::context::ContextSnapshot;
    use teams_for_rust_laravel::{Team, TeamId, enter_team, leave_team, scoped_model};

    use crate::context::Subject;
    use crate::error::LifecycleError;
    use crate::subject::RestoresSubjectContext;

    /// The hidden-context stack of the contexts this bridge replaced, innermost last.
    const PREVIOUS: &str = "roundly-lifecycle.teams.previous";

    /// The teams bridge.
    #[derive(Debug, Clone, Copy, Default)]
    pub(crate) struct TeamsSubjectContext;

    fn team_key(value: Option<&Value>) -> Option<TeamId> {
        match value? {
            Value::Number(number) => number.as_i64().map(TeamId::Int),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
    }

    fn label(subject: &Subject) -> (String, String) {
        subject.reference.as_ref().map_or_else(
            || ("subject".to_owned(), "?".to_owned()),
            |reference| (reference.kind.clone(), reference.id.to_string()),
        )
    }

    fn stack() -> Vec<ContextSnapshot> {
        laravel::context::get_hidden::<Vec<ContextSnapshot>>(PREVIOUS).unwrap_or_default()
    }

    #[async_trait]
    impl RestoresSubjectContext for TeamsSubjectContext {
        async fn enter(&self, subject: &Subject) -> Result<(), LifecycleError> {
            let Some(kind) = subject.reference.as_ref().map(|reference| reference.kind.clone()) else {
                return Ok(());
            };
            let Some(scoped) = scoped_model(&kind).await else {
                return Ok(());
            };
            let raw = subject.attribute(scoped.column);
            let team = match team_key(raw) {
                Some(key) => Team::not_trashed().filter(Team::id.eq(key)).first().await?,
                None => None,
            };
            let Some(team) = team else {
                let (kind, id) = label(subject);
                let key = match raw {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Number(number)) => number.to_string(),
                    _ => "none".to_owned(),
                };
                return Err(LifecycleError::SubjectContextUnavailable(format!(
                    "The [{kind} #{id}] belongs to team [{key}], which does not exist (deleted or never stored): its tenant context cannot be restored."
                )));
            };
            let previous = enter_team(&team).await;
            let mut previous_contexts = stack();
            previous_contexts.push(previous);
            laravel::context::add_hidden(PREVIOUS, &previous_contexts);
            Ok(())
        }

        async fn leave(&self, subject: &Subject) {
            let Some(kind) = subject.reference.as_ref().map(|reference| reference.kind.clone()) else {
                return;
            };
            if scoped_model(&kind).await.is_none() {
                return;
            }
            let mut previous_contexts = stack();
            let Some(previous) = previous_contexts.pop() else {
                return;
            };
            if previous_contexts.is_empty() {
                laravel::context::forget_hidden(PREVIOUS);
            } else {
                laravel::context::add_hidden(PREVIOUS, &previous_contexts);
            }
            // Restoring is a context write; only the announcement can fail, and it isn't ours.
            let _ = leave_team(&previous).await;
        }
    }
}
