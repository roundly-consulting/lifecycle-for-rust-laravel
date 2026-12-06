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

/// An actor named by its canonical digits ("5") is the integer actor 5, for the rules and the
/// history alike; any other key stays as given.
fn canonical(actor: ModelRef) -> ModelRef {
    match actor.int_key() {
        Some(id) if !matches!(actor.id, RefKey::Int(_)) => ModelRef::new(actor.kind, id),
        _ => actor,
    }
}

/// The actor of a call: none for a system call, the explicit one, else the request's
/// authenticated user (when `LIFECYCLE_ACTOR_FROM_AUTH` is on and [`ActorFromAuth`] runs).
pub(crate) fn resolve(explicit: Option<ModelRef>, system: bool) -> Option<ModelRef> {
    if system {
        return None;
    }
    if let Some(actor) = explicit {
        return Some(canonical(actor));
    }
    if !package_toolkit_for_rust_laravel::app::is_running() {
        return None;
    }
    if !LifecycleConfig::current().actor_from_auth {
        return None;
    }
    AUTHENTICATED.try_with(Clone::clone).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_call_has_no_actor_and_an_explicit_one_wins() {
        let ada = ModelRef::new("user", 1);
        assert_eq!(resolve(Some(ada.clone()), true), None);
        assert_eq!(resolve(Some(ada.clone()), false), Some(ada));
        // Outside an application and outside a request: nobody.
        assert_eq!(resolve(None, false), None);
    }
}
