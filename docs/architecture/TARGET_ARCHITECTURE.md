# Target architecture — Movie Party A0 / prompt #09

Proposed direction from prompt #08 and the owner's clarification: **actual
inside-app presentation first**, when authorized and supported. Never silently
use a system browser and call it Movie Party playback. The architecture below is
a plan, not a claim that any new route is implemented. It keeps the existing
Tauri/React/Rust/SQLite/QUIC/WebRTC/libmpv/Tailscale stack and one Rust sync
authority. No new distributed service, paid server, hosted relay, TURN,
dependency or framework rewrite. The [current audit](CURRENT_ARCHITECTURE_AUDIT.md)
describes the as-built paths and evidence.

## Target boundary and ownership

```text
 One Movie Party Cinema / Home discovery             Room features
 React renders media surface + controls            Membership/chat/reactions
 shows pending / applied / failure                  existing room-owned call
        | authorized user intent and snapshots           |
        +------------------- Tauri/main -----------------+
                                 |
                       Current AppRuntime owner
                       room + source transaction
                                 |
                Existing Rust sync / host authority over QUIC
                                 |
                    RoomPlayback + PlaybackSession
      exact room, source identity, operation id, generation and capability
                   | one installed backend per seat |
          +--------+-----------+------------+--------+---------+
          |                    |            |                  |
 native libmpv          official YouTube   allowed          explicit
 local file /           embed or licensed  in-app site      external
 permitted direct URL   official route     integration      compatibility
 installed app video    app-owned surface  isolated surface selected and
 (codec permitting)     actual player      only             labeled externally

 Source discovery may suggest a title/region/offer; cannot create entitlement.
 Observed source identity, player events and applied receipts flow back through the
 same adapter contract; no independent frontend/browser clock or consensus.
 Existing local SQLite, authorized peer media flows and private phone/companion
 projections remain separate from decoding, login and entitlement.
```

1. A source request carries the user's selection, not browser state. Model
   **presentation location**, verified identity, selection authorization and
   supported capabilities separately. `GenericWeb`, mappable metadata or an
   available external runtime cannot stand in for a true in-app surface.
2. Existing request-owned creation stages source under current authorization,
   verifies the requested title/episode/asset and availability, then installs
   exactly one adapter/generation. Unsupported/not entitled/temporarily
   offline/pending/conflict are honest states with clear next action.
   Replacement retires only the old generation; keep already verified outputs
   and paused recovery rules when replacement fails.
3. Rust accepts a command once for the current operation and only confirms an
   applied outcome from the matching source/adapter observation. Use existing
   `RoomPlayback`/`PlaybackSession` and host coordinator; repair thin mappings
   instead of doing duplicate direct dispatch. Retain separate UI, room state,
   playback lifecycle and per-participant readiness projections where they
   represent genuinely different facts.
4. One Cinema hosts every allowed in-app surface, and its room controls remain
   usable for an explicitly chosen external session. Lobby/Ready/Cinema,
   membership, chat/reactions, and room call/permissions keep their existing
   ownership. The external state must visibly say where video is playing.
   A source change cannot reset Chat, host authority, Ghost or explicit Privacy
   re-enable policy as an incidental renderer operation.
5. Discovery and each seat's provider authorization remain independent.
   Provider-controlled login in a permitted isolated session or supported
   official linking only. The app does not collect/copy/store or transmit
   provider passwords, cookies, authorization headers or DRM keys. No
   technical-protection, playback restriction, origin, account/subscription
   or region circumvention. No arbitrary untrusted site shares the privileged
   main WebView interface; an accepted embedding stays at the supported,
   isolated integration boundary. Keep unsupported outcomes even if no
   external route is available.

## Explicit P1–P3 acceptance matrix

These are future acceptance requirements, not permission to start future
prompts in A0. Local synthetic/owned-media evidence and separately permitted
packaged or live acceptance must be reported independently.

| Slice / source | What counts as actual in-app success | Negative/optional behavior required | Local evidence and external caveat |
|---|---|---|---|
| Foundation: authorized local file | Video and audio render inside the existing single Cinema via native libmpv. Host/guest play/pause/seek observe the correct file and converge through the existing coordinator; friends/chat/call remain usable. | Missing, moved, incomplete or unsupported file is not Playable. Recovery/retention stays consistent. No external browser needed for the native route. | Use authorized generated/committed fixtures and actual native observations with two loopback runtimes. Packaged platforms and external devices belong to their own gate. |
| P1: authorized direct video URL | A user-permitted, supported media URL renders its own audio/video inside Cinema with the chosen decoder. Duration/seek capability and playhead must come from observed media; participant readiness, pause/seek/rejoin and refusals follow normal authority. Do not promise that every container, live format or site URL is a direct playable source. | A webpage, expired link, unavailable codec/track, restricted or unsupported media yields a truthful actionable result. Never implicitly open a browser. An explicit supported compatibility choice displays an external indicator. | Owned loopback video with representative enough duration, genuine rendering/controls, normal missing media or transient failure, stale source ignored. A transport response alone is not a real rendered result. |
| Foundation carried into P2: official YouTube embed | Permitted videos actually render in the app-owned official embed in Cinema, with real observed support for the declared controls. Sync/chat/call do not need the external window. Preserve normal provider behavior and video identity. | Respect ineligible embeds, ads, page/gesture requirements or refusal; display failure or offer a user-selected permitted external route. No silent managed/external launch. | Isolated embed contract fixture validates wiring only. A live permitted video and correct real control/OS behavior require separate acceptance. |
| P2: compatible authorized website | Only sites/assets with a supported, permitted embedding/integration. The player actually paints inside Cinema and returns observed capabilities with legitimate controls through the existing contract. Use source identity rather than generic tab/title. | No synthetic success, embedded impersonation of an external tab, or origin/credential workaround. Site restriction or missing valid surface remains unavailable or offers explicitly named supported external playback. | Begin with approved or owned, embeddable fixture pages in an isolated context; require real rendering plus permitted commands, no implicit navigation, and room continuity while the source changes. Each actual site/platform is a separate decision. |
| P3: subscription account / provider | Only a documented, supported official route can claim in-app subscription playback. Provider operates authentication; region/availability and that participant's entitlement, title and episode are separately verified. UI says in-app only if that authorized player truly renders in Cinema. | If blocked/unsupported, show compatibility and next action, not an invented play button or implied universal support. An eligible browser fallback is optional, explicitly chosen and labeled before launch. No automatic personal browser/profile or credential access. | Fake provider responses can prove selection, not accounts/entitlement/protected playback. Actual named provider/region/platform and legal account conditions require separate evidence/authorization; do not run protected-media or entitlement tests in this audit. |

**All route gates:** one real Cinema, no silent external process/tab activation,
approved/allowed rendered output, recognized CommandId/generation and observed
application or truthful failure, two-seat behavior on owned fixtures, chat
continuity, opt-in calls, and unchanged privacy semantics. A browser fixture,
unit test, build or click on an official offer is not provider verification.
A packaged test must record the approved OS/surface, SHA, source identity,
control capabilities, positive and ordinary refusal evidence; a real device and
an authorized account are separately scoped. Keep earlier hardware/hosted
exceptions; do not use the owner's personal browser, profiles, apps,
credentials or Keychain automatically.

## Migration choices and risk

| Change, only after authorization | Benefit | Migration / regression risk | Compatibility conditions | Needed for in-app phases? |
|---|---|---|---|---|
| Correct normalized application receipts and name current route lifecycle explicitly (A0-01/05) | Pending→applied/refused becomes reliable; UI can distinguish a prepared route from a loaded player. | Existing provider delivery still updates host result through parallel projections; changing only one may make results disagree. | Keep wire/command versions and legacy public error/snapshot fields until both old and new shapes are covered. Use ordered same-generation fixture evidence. | Yes before a new adapter depends on reliable receipts; narrow change rather than architecture rewrite. |
| Reuse request-owned local/media stages for an in-app source (A0-02) | Existing create/cancel/abort rules cover direct sources without a second room lifecycle. | Wrong source, loss of paused start, cache/rollback path or implicit external route could regress; new routes must not inherit a stale player. | Preserve native file behavior, transfer identity, cancellation and older peer fallback. If a source capability isn't understood, refuse safely rather than silently alter the presenter. | Yes for P1 and subsequent route work. |
| Move proved slow presentation/storage work outside global critical sections only where justified (A0-03/04) | Reduce UI/peer command stalls and native/media coupling. | Changing lock order, lease lifetime or stale commit behavior can expose races. | Preserve short, verified lock-owned transition and snapshot invariants, existing M33A stage-verify-install fences and lifecycle tests. First obtain traces/normal operating evidence; use managed stress fixtures only. | Conditionally before new renderer work sharing the implicated lock; no broad changes solely for size. |
| Normalize provider/official embed bridge registration and require explicit external route selection | Enforces actual in-app policy and one visible location; clear unavailable states. | Guest and older managed/companion/YouTube routes are not equivalent; a manual-seeming mapping could preserve an automatic launch or break the only legitimate route. | Existing source choice/episode revision and intentional fallbacks remain available when supported; preserve wire negotiation with explicit unavailable for unmatched versions. No new cross-service credential flow. | Yes for P2/P3 acceptance and guest route paths; no universal provider promise. |
| Preserve the single AppShell call lease and unified interface (A0-08) | Room UI and consent remain stable through player changes. | Mounting an additional cinema or mesh reopens media/duplicates audio. | Keep participant link scope and existing Ghost/Privacy and phone grants; physical camera/mic acceptance stays separate. | Yes, preservation instead of a rewrite. |
| Retire shim/duplicate routing or dependencies only after reference and runtime evidence (A0-05/06/07) | Simpler ownership, fewer placebo adapters and projections. | Removal could strand older peer, no-adapter prep, build/platform-specific code, or report capability separation. | Preserve existing wires, migrations, debug/release boundaries and real acceptance; require scoped before/after evidence. | Only where required; cleanup unrelated to new playback must wait. |
| Guard durable resume and observed recovery independently (A0-10–A0-17) | Live path can recover or fail clearly without stale history choosing media/credentials. | Concurrent cancellation, phone/app stop and fallback can overlap session generations. | Don't weaken physical/security controls, carry prior high evidence, use local transactions and correct defaults. | Source-aware resume and recovery are required per supported route; physical/platform certification can be held separately. |

Suggested safe order, after authorization for each item:

1. Review A0 report and assign individual next prompt. Pin the exact local
   baseline; add benign regressions for the evidence-backed ordinary
   acknowledgment and route/fallback gaps. Define source, adapter and resource
   ownership on the existing runtime. Do not begin source-facing P1–P3 work
   before those gates are understood.
2. Simplify only demonstrated duplicated/incorrect paths needed for the next
   item. Maintain the verified native/YouTube/QUIC and Ghost/Privacy baselines.
   Address lock-held I/O with measured evidence and request-owned leases, one
   boundary at a time; no new clocks or bulk removals.
3. Prove real in-app P1 on owned direct-media fixtures and preserve local and
   in-app official YouTube. Then P2 only for compatible sites with permissible
   presentation. Prove explicit external selection, including guest flow,
   failure paths and visible external state.
4. P3 only for legitimate official provider capabilities. Keep unsupported
   clear and defer any permission/platform not verified. Final product
   acceptance checks runtime on both devices and exact hosted results at the
   authorized published SHA. The owner controls publication.

Use the baseline's frozen dependency locks and local CI equivalents for each
implementation, track real route performance (native first frame 3,000 ms,
90% steady delivery, 1× encode; frontend caps 760/160/128 KiB), and don't
repeat hosted tests to discover local failures. Earlier timing misses remain
documented; a quiet fixture is not a latency guarantee for all devices.

## A2: Measured runtime and startup boundaries

- The single libmpv software renderer remains authoritative. mpv events are
  drained even while idle; with its native update signal present, empty
  ticks must not read geometry or resize a frame buffer. Continue to validate
  delivery and visual behavior on the existing CALayer/GDI paths before
  changing buffer lifetime or platform decoding.
- Home and recovery flows stay eager. Settings and Discover load only when
  requested, underneath their own suspense/failure surface. A secondary
  screen failing to load must not tear down the outer room audio, invitation
  ingestion or snapshot lifecycle.
- The measured benefit does not require changing QUIC scheduling, wire or
  snapshot semantics. Advance a change there only with both bulk throughput
  and concurrent control results; retain receiver-authoritative ACKs and
  room generations. The [A2 report](../A2_PERFORMANCE_RESILIENCE_REPORT.md)
  records the rejected stream-priority prototype and unverified platform
  boundaries.

### M32A: explicit optional browser handoff

The official in-app route has no implicit browser fallback. A distinct local
action may choose the owned managed window after the current public embed
was verified locally and later suffers a compatible WebView failure, never
for a reported access/embedding refusal. The request carries the current
selection context, not a supplied browser URL. The managed window is
attached to the existing room adapter/generation and cannot replace the
host selection, imply Ready, or take over call/chat. The verified recovery
pause belongs to the same adapter. Default-browser opening and unsupported
subscription/site playback remain visibly manual. Source scaffolds, paired protocol clients, and physically verified integrations
are separate support states; see [the M32A report](../M32A_OPTIONAL_BROWSER_FALLBACK_REPORT.md).

### M32B: catalogues and watching-history identity

Catalogue identity is movie, series, or explicitly verified episode metadata;
its regional availability remains metadata at the documented movie, series
or season scope. It does not create a provider URL or playback authority.
History is local and maps separately to exact native-file, direct-video,
public YouTube, manual website or canonical provider-title routes. The backend
resolves native resume from the saved record and verifies its content identity
before creating a room. Browser-only history opens only by explicit local
choice and supplies no synthetic position/Ready acknowledgment. See
[the M32B report](../M32B_AMENDED_DISCOVERY_REPORT.md).
