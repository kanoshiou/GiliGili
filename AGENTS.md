# GiliGili

GiliGili is a Bilibili desktop client built with Rust and GPUI.

## Working Principles

* Do not add code comments or write or modify documentation unless explicitly requested.
* Identify the user's intended outcome and trace the current behavior before changing it. Consider removing complexity, improving defaults, or reusing an existing capability before adding a setting, page, or abstraction.
* Fix the underlying cause. Check other callers and entry points that share the same mechanism. Fix confirmed instances within scope and leave unrelated code alone.
* Share implementations when behavior, lifecycle, and invariants match. Keep feature-specific decisions with their owners. Prefer mature, actively maintained libraries when they reduce complexity.
* When changing a platform’s implementation, check whether the same mechanism exists on other platforms.
* Avoid having multiple undocumented implementation sources for the same capability.
* When changes affect architectural boundaries, infrastructure, or long-term maintenance costs, proactively explain the trade-offs to the user.
* When completing a task, disclose any newly introduced technical debt and unverified assumptions.

## Architecture

* Wire concrete services, storage, playback backends, and UI in `giligili`. Keep application rules in `app-core` and playback rules in `media-core`, both independent of GPUI. Let playback, downloads, and accounts own their state transitions.
* Compose features and app-wide navigation in `app-ui`. Keep feature views and GPUI tasks in their owning UI crates. Put shared UI state and services in `ui-core` and reusable controls in `ui-kit`. Keep both independent of feature crates and `app-ui`.
* All UI crates call application interfaces for business operations. Never issue network requests directly from UI code. Map external API DTOs in `adapter` and keep them out of application and domain models.

## State and Data Integrity

* Use types to express valid states and give shared defaults and constants a single source of truth. Validate and convert page numbers, cursors, identifiers, and timestamps at input and protocol boundaries.
* Keep result snapshots, pagination positions, and selection under one owner. Let loading state hold a replaceable fetch task. Reuse loading state types only when request replacement and result retention rules match.
* When relying on GPUI `Task` cancellation to prevent stale results, apply results synchronously in the foreground task after its final `await`. Blocking background work may still finish. Manage writes, subscriptions, and downloads according to their own lifecycles.
* Distinguish invalid input, malformed responses, failed requests, and valid empty results. Let the UI decide prompts and retry actions. Log operation context and safe error sources. Exclude credentials and response bodies.

## UI Design

* Build a compact desktop UI inspired by macOS and Zed. Use the sidebar for app-wide navigation and the unified toolbar for view tabs, global search, and page actions. Keep filters with their content. Let grids reflow and constrain reading and settings widths.
* Prioritize video and artwork. Use the shared theme, Iconoir icons, small radii, subtle surfaces, and thin dividers. Reserve solid accent fills for primary actions. Use soft selection tints and distinct hover and keyboard focus states.
* Reuse GPUI Kit controls by function. Keep frequent actions visible, group secondary actions in menus, and give icon-only actions tooltips. Remove copy that repeats labels. Explain consequences, scope, and timing when they affect decisions.
* Group settings by task, common options first. Align labels on the left and controls on the right when space allows. Use in-page detail views for complex settings. When another page owns a capability, show a summary and link to it.
* Anchor popovers to their triggers and keep them reachable by pointer and keyboard. Escape closes the popover and restores trigger focus. Preview changes while dragging. Keep motion brief and respect reduced-motion preferences.
* Show routine feedback inline without shifting layout. Reserve global notifications for critical errors, blocking conditions, and asynchronous results requiring attention.

## Performance

* Keep per-frame work proportional to visible content. Virtualize growing lists and grids. Isolate high-frequency playback and danmaku updates from stable views.
* Keep blocking I/O, decoding, and expensive computation off the UI thread. Bound concurrency and cache growth. Prioritize visible content and user interactions over prefetching.

## Verification

* Use the fastest test that can detect the failure. Exercise the full application when the outcome depends on integration with the runtime environment.
* For regressions, verify that the test fails before the fix and passes afterward under the same conditions whenever possible.
* Trace affected settings and account options through persistence and application decisions to the actual request, playback operation, or rendered result. Check default values and any existing user overrides.
* For **complex** visual or interaction changes, run the application where possible, and test the affected state transitions. Check relevant edge cases, such as long text, optional badges, empty states, and narrow windows.
* Identify the bottleneck before optimizing. Compare measurements under the same conditions, and distinguish observations from assumptions.
* For packaging or platform changes, test the affected artifacts on the target platform, and distinguish a successful build from runtime verification.
* Verify observable behavior and invariants at the lowest layer that faithfully exercises them.
* Cover representative states, transitions, and failure modes. Generalize regressions into reusable tests of the underlying mechanism.
* Exercise integration boundaries in their real runtime environment when lower-level tests cannot establish correctness.
