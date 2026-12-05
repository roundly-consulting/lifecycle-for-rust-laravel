//! Optional bridges to other Roundly crates (the PHP `Bridges/`).

#[cfg(feature = "teams")]
pub(crate) mod teams {
    //! teams-for-rust-laravel (feature `teams`, the PHP `Bridges\Teams\TeamsSubjectContext`): a
    //! subject registered as team-scoped is acted on inside its own team's context, so a
    //! console sweep or a queued job writes to it as that team. The work runs under
    //! [`run_as`](teams_for_rust_laravel::run_as): the team is the work's own scope, never seen
    //! by other futures of the request (they fail closed meanwhile), and the caller's context is
    //! untouched, failures included. A subject whose team was deleted (or never stored) is
    //! refused with `SubjectContextUnavailable`; every other subject runs as it is.

    use package_toolkit_for_rust_laravel::async_trait;
    use serde_json::Value;
    use teams_for_rust_laravel::{KeyType, Team, TeamId, run_as, scoped_model};

    use crate::context::Subject;
    use crate::error::LifecycleError;
    use crate::subject::{RestoresSubjectContext, SubjectWork};

    /// The teams bridge.
    #[derive(Debug, Clone, Copy, Default)]
    pub(crate) struct TeamsSubjectContext;

    /// The stored team key, read as the configured key type (`TEAMS_PRIMARY_KEY_TYPE`).
    fn team_key(value: Option<&Value>) -> Option<TeamId> {
        match value? {
            Value::Number(number) => TeamId::parse_as(&number.to_string(), KeyType::configured()),
            Value::String(text) => TeamId::parse_as(text, KeyType::configured()),
            _ => None,
        }
    }

    fn label(subject: &Subject) -> (String, String) {
        subject.reference.as_ref().map_or_else(
            || ("subject".to_owned(), "?".to_owned()),
            |reference| (reference.kind.clone(), reference.id.to_string()),
        )
    }

    /// The subject's team: `None` for a subject the teams crate doesn't scope.
    async fn team_of(subject: &Subject) -> Result<Option<Team>, LifecycleError> {
        let Some(kind) = subject.reference.as_ref().map(|reference| reference.kind.clone()) else {
            return Ok(None);
        };
        let Some(scoped) = scoped_model(&kind).await else {
            return Ok(None);
        };
        let raw = subject.attribute(scoped.column);
        let team = match team_key(raw) {
            Some(key) => Team::not_trashed().filter(Team::id.eq(key)).first().await?,
            None => None,
        };
        if let Some(team) = team {
            return Ok(Some(team));
        }
        let (kind, id) = label(subject);
        let key = match raw {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => "none".to_owned(),
        };
        Err(LifecycleError::SubjectContextUnavailable(format!(
            "The [{kind} #{id}] belongs to team [{key}], which does not exist (deleted or never stored): its tenant context cannot be restored."
        )))
    }

    #[async_trait]
    impl RestoresSubjectContext for TeamsSubjectContext {
        /// Checks the subject's team exists; the context itself is entered by
        /// [`within`](RestoresSubjectContext::within) only.
        async fn enter(&self, subject: &Subject) -> Result<(), LifecycleError> {
            team_of(subject).await.map(|_| ())
        }

        async fn within(&self, subject: &Subject, work: SubjectWork<'_>) -> Result<(), LifecycleError> {
            let Some(team) = team_of(subject).await? else {
                work.await;
                return Ok(());
            };
            run_as(&team, work)
                .await
                .map_err(|error| LifecycleError::from(error.into_framework()))
        }
    }
}
