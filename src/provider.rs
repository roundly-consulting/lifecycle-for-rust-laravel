//! The service provider: config, translations, the API, the subject registry and its listeners.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::embed::Embedded;
use laravel::event::Event;
use laravel::foundation::ServiceProvider;
use laravel::model::{Created, Deleted, Updated};
use package_toolkit_for_rust_laravel::{reference, translation};

use crate::NAMESPACE;
use crate::actions::internal::{InitializeLifecycle, SubjectDeleted, SubjectRestored, SubjectSaved};
use crate::config::LifecycleConfig;
use crate::contract::LifecycleApi;
use crate::error::LifecycleError;
use crate::manager::LifecycleManager;
use crate::subject::{self, LifecycleSubject, Subjects};

static LANG: Embedded = laravel::embed!("resources/lang");

laravel::db::migrations!(fn migrations = "database/migrations");

type Registration = Arc<dyn Fn(&mut Registrar, &Subjects) + Send + Sync>;

/// Registers the package: config, translations, the API, migrations, commands, and every
/// subject type with its model listeners.
///
/// ```ignore
/// providers.add(LifecycleServiceProvider::new().subject::<Listing>());
/// ```
#[derive(Clone, Default)]
pub struct LifecycleServiceProvider {
    subjects: Vec<Registration>,
}

impl fmt::Debug for LifecycleServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LifecycleServiceProvider")
            .field("subjects", &self.subjects.len())
            .finish()
    }
}

impl LifecycleServiceProvider {
    /// The provider, with no subject types yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the host model `M` (the PHP `lifecycle.subjects` list): its definitions compile
    /// at boot, and its `Created`, `Updated` and `Deleted` events start, adopt, pause, resume
    /// and purge its histories.
    #[must_use]
    pub fn subject<M: LifecycleSubject>(mut self) -> Self {
        self.subjects.push(Arc::new(|app: &mut Registrar, subjects: &Subjects| {
            subjects.register::<M>();
            listen::<M>(app);
        }));
        self
    }
}

fn entry<M: LifecycleSubject>(model: &M) -> (&'static str, crate::keys::SubjectKey) {
    (M::META.morph, *M::META.key.get(model))
}

fn listen<M: LifecycleSubject>(app: &mut Registrar) {
    app.events()
        .listen_at_dispatch(async |event: Event<Created<M>>| -> laravel::Result<()> {
            let (morph, id) = entry(&event.model);
            let entry = subject::subjects().await?.get(morph)?;
            Ok(InitializeLifecycle::execute(&entry, id).await?)
        })
        .listen_at_dispatch(async |event: Event<Updated<M>>| -> laravel::Result<()> {
            let (morph, id) = entry(&event.model);
            let entry = subject::subjects().await?.get(morph)?;
            let changed: Vec<&str> = event.changes.columns().collect();
            if let Some(deleted_at) = M::DELETED_AT
                && changed.contains(&deleted_at)
            {
                let trashed = subject::read(&entry, id, false)
                    .await?
                    .is_some_and(|row| row.trashed(&entry));
                if trashed {
                    SubjectDeleted::execute(&entry, id, false).await?;
                } else {
                    SubjectRestored::execute(&entry, id).await?;
                }
            }
            Ok(SubjectSaved::execute(&entry, id, &changed).await?)
        })
        .listen_at_dispatch(async |event: Event<Deleted<M>>| -> laravel::Result<()> {
            let (morph, id) = entry(&event.model);
            let entry = subject::subjects().await?.get(morph)?;
            Ok(SubjectDeleted::execute(&entry, id, true).await?)
        });
}

impl ServiceProvider for LifecycleServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        package_toolkit_for_rust_laravel::configure(config, env);
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        translation::register(NAMESPACE, &LANG);
        reference::register_default(app);
        app.instance_as(Arc::new(LifecycleManager) as Arc<dyn LifecycleApi>);
        let subjects = Subjects::default();
        for registration in &self.subjects {
            registration(app, &subjects);
        }
        app.instance(subjects);
        if app.config().section::<LifecycleConfig>().run_migrations {
            app.migrations().add(migrations());
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.config()
            .section::<LifecycleConfig>()
            .validate()
            .map_err(LifecycleError::InvalidConfiguration)?;
        let subjects = app.resolve::<Subjects>().await?;
        if let Some(error) = subjects.errors().into_iter().next() {
            return Err(error.into());
        }
        Ok(())
    }
}
