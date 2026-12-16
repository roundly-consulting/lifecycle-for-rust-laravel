//! Who performs a call (the PHP `ActorResolver`): nobody in system context, the explicit `by()`
//! actor, else (with `LIFECYCLE_ACTOR_FROM_AUTH`, on by default) the authenticated user that the
//! [`ActorFromAuth`] middleware took from the request.

use std::fmt;
use std::marker::PhantomData;

use laravel::auth::Authenticatable;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::model::Model;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

use crate::config::LifecycleConfig;
use crate::error::LifecycleError;

tokio::task_local! {
    /// The request's authenticated user, for the calls the request makes.
    static AUTHENTICATED: Option<ModelRef>;
}

/// Route middleware that makes the request's authenticated `U` the actor of every lifecycle call
/// the request makes without its own [`by`](crate::LifecycleHandle::by) (the PHP
/// `lifecycle.actor.from_auth`). A guest leaves the actor empty; a system call has none.
///
/// The user is the one the guard that authenticates `U` gives (PHP's `actor.guard`). It holds for
/// the request's own future only: a queued job or a task the request spawns gets no actor from it,
/// as a PHP job has no authenticated user.
///
/// ```no_run
/// # use laravel::auth::{Authenticatable, RememberToken};
/// # use laravel::hash::PasswordHash;
/// # #[laravel::model::model]
/// # #[derive(Authenticatable)]
/// # pub struct User {
/// #     pub id: i64,
/// #     #[auth(username)]
/// #     pub email: String,
/// #     #[serde(skip)]
/// #     pub password: PasswordHash,
/// #     #[serde(skip)]
/// #     pub remember_token: Option<RememberToken>,
/// # }
/// # async fn publish(_request: laravel::http::Request) -> laravel::Result<&'static str> { Ok("ok") }
/// use laravel::Application;
/// use lifecycle_for_rust_laravel::ActorFromAuth;
///
/// Application::configure().with_routing(|routing, _| {
///     routing.web(|route| {
///         route.post("/listings/{listing}/publish", publish).middleware(ActorFromAuth::<User>::new());
///     });
/// });
/// ```
pub struct ActorFromAuth<U> {
    user: PhantomData<fn() -> U>,
}

impl<U> ActorFromAuth<U> {
    /// The middleware.
    #[must_use]
    pub const fn new() -> Self {
        Self { user: PhantomData }
    }
}

impl<U> Default for ActorFromAuth<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> Clone for ActorFromAuth<U> {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl<U> fmt::Debug for ActorFromAuth<U> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("ActorFromAuth").finish()
    }
}

impl<U> Middleware for ActorFromAuth<U>
where
    U: Authenticatable + Model,
    U::Key: Into<RefKey>,
{
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let actor = if LifecycleConfig::current().actor_from_auth {
            request.user::<U>().await?.map(|user| ModelRef::of(&user))
        } else {
            None
        };
        Ok(AUTHENTICATED.scope(actor, next.run(request)).await)
    }
}

/// An actor in the stored spelling of its key ([`ActorKey`](crate::ActorKey)), for the rules and
/// the history alike: canonical digits ("5") are the integer actor 5, a lower-case ULID is upper
/// case. A key of another type, or a non-canonical one ("05", "+5"), is refused, so the history
/// never stores an actor type without its key.
fn canonical(actor: ModelRef) -> Result<ModelRef, LifecycleError> {
    match crate::keys::actor(&actor.id) {
        Some(id) => Ok(ModelRef::new(actor.kind, crate::keys::actor_ref(&id))),
        None => Err(LifecycleError::usage(format!(
            "Only {} actor keys are supported, [{}] given.",
            crate::keys::described(crate::keys::actor_key_type()),
            actor.id
        ))),
    }
}

/// The actor of a call: none for a system call, the explicit one, else the request's
/// authenticated user (when `LIFECYCLE_ACTOR_FROM_AUTH` is on and [`ActorFromAuth`] runs).
///
/// # Errors
///
/// [`LifecycleError::InvalidUsage`] for an actor whose key this build can't store.
pub(crate) fn resolve(explicit: Option<ModelRef>, system: bool) -> Result<Option<ModelRef>, LifecycleError> {
    if system {
        return Ok(None);
    }
    if let Some(actor) = explicit {
        return canonical(actor).map(Some);
    }
    if !package_toolkit_for_rust_laravel::app::is_running() {
        return Ok(None);
    }
    if !LifecycleConfig::current().actor_from_auth {
        return Ok(None);
    }
    AUTHENTICATED
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .map(canonical)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_call_has_no_actor_and_an_explicit_one_wins() {
        let ada = ModelRef::new(
            "user",
            crate::keys::actor_ref(&crate::keys::zero::<crate::ActorKey>(crate::keys::actor_key_type())),
        );
        assert_eq!(resolve(Some(ada.clone()), true).ok(), Some(None));
        assert_eq!(resolve(Some(ada.clone()), false).ok(), Some(Some(ada)));
        // Outside an application and outside a request: nobody.
        assert_eq!(resolve(None, false).ok(), Some(None));
    }

    #[test]
    fn an_actor_key_of_another_type_is_refused() {
        let wrong = if crate::actor_key_type() == "bigint" {
            ModelRef::new("user", "05")
        } else {
            ModelRef::new("user", 5)
        };
        assert!(matches!(
            resolve(Some(wrong), false),
            Err(LifecycleError::InvalidUsage(_))
        ));
    }
}
