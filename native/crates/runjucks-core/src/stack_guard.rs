//! Stack-growth guards for deeply nested templates.
//!
//! Parsing, rendering, cloning, and dropping the AST all recurse with the nesting depth of the
//! template (nested parentheses, `not`/`-` prefixes, nested blocks, long operator chains). On the
//! default thread stacks used by Node.js and Rust test threads, a few hundred levels are enough to
//! overflow the stack and abort the process. [`grow`] runs its closure on a fresh stack segment
//! whenever the remaining stack is small, so deep inputs either complete or fail with a normal
//! error instead of crashing.

/// Stack space that must remain before a new segment is allocated.
const RED_ZONE: usize = 2 * 1024 * 1024;
/// Size of each new stack segment.
const SEGMENT: usize = 4 * 1024 * 1024;

/// Runs `f`, growing the stack first if less than the red zone remains.
#[inline]
pub(crate) fn grow<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, SEGMENT, f)
}

/// Future adapter that polls its inner future on a grown stack when the remaining stack is small.
///
/// The async renderer boxes every recursive step, but polling still nests one poll frame per
/// nesting level, so deeply nested templates overflow the stack without this guard.
#[cfg(feature = "async")]
pub(crate) struct GrowFuture<F>(pub(crate) F);

#[cfg(feature = "async")]
impl<F: std::future::Future> std::future::Future for GrowFuture<F> {
    type Output = F::Output;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        // The inner future is boxed (`Pin<Box<dyn Future>>`), so moving the adapter never moves it.
        let inner = unsafe { self.map_unchecked_mut(|s| &mut s.0) };
        grow(|| inner.poll(cx))
    }
}

/// Wraps a boxed async recursion step with [`GrowFuture`].
#[cfg(feature = "async")]
#[inline]
pub(crate) fn grow_future<'a, T: 'a>(
    fut: std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>> {
    Box::pin(GrowFuture(fut))
}
