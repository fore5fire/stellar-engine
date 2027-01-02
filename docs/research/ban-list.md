# Ban List Management

## Goals

Provide a server-authoritative, persistent ban list that supports temporary and permanent bans, survives restarts, and enforces bans consistently across sessions and reconnects.

## Data model

Each ban record contains:

- `subject`: an immutable, server-resolved player/account identifier; never rely on a mutable display name.
- `reason`: a human-readable, optionally audited reason.
- `created_at` and `expires_at`: UTC timestamps. A missing or null `expires_at` means a permanent ban.
- `source`: the actor or administrative path that created the ban.
- `revision`: a monotonically increasing version used for optimistic concurrency and safe updates.

The list supports add, update, remove/unban, query, and list operations. Administrative changes require authorization and are audited. A ban may be replaced by a newer ban for the same subject; removal requires an explicit unban or expiry and must not silently delete history.

## Persistence

Ban records are stored server-side, not in client memory or a client-provided save file. Writes use an atomic commit or transaction so a crash cannot leave a half-written record. The persistent store is the source of truth; any cache is rebuilt from it after restart. Updates include a revision check to prevent two administrators from overwriting each other.

A successful create, update, unban, or list response is acknowledged only after the change is durable. If durability cannot be confirmed, return an error rather than reporting success. Backups and migration procedures should preserve ban identifiers, timestamps, and revisions.

## Expiry

Expiry is evaluated against a server-controlled UTC clock. A ban is active while `now < expires_at`; at or after `expires_at` it is inactive. Permanent bans never expire. Expiry does not require a client action and must not depend on the banned player being online.

Lazy expiry may be used for lookups, but periodic maintenance should retire or archive expired records. Expiration and manual unban are distinct: an expired ban remains inactive without requiring an administrative deletion. Clock changes must be handled using persisted absolute timestamps and monotonic elapsed time for scheduling where available. System tests must cover expiry during downtime and clock adjustments.

## Enforcement

Before admitting a connection, the server resolves the subject and checks the authoritative ban state. An active ban rejects the connection and returns a safe denial reason without exposing other players' data. The check repeats when identity or session state changes, so reconnects, account switches, and resumed sessions cannot bypass it.

Enforcement is fail-closed for storage failures: if the server cannot determine whether a subject is banned, it must not grant access based on stale or missing state. A ban created while a session is active takes effect at the next session validation or immediately if the server supports active-session revocation. Clients may cache a denial for UX, but caching never overrides the server decision.

## Tests

1. **Persistence:** add a temporary and a permanent ban, restart the server, and verify both records and their metadata are unchanged.
2. **Atomicity and concurrency:** interrupt a write and run competing updates; verify no partial record appears and revision conflicts are rejected.
3. **Expiry boundaries:** verify a ban is active immediately before `expires_at`, inactive exactly at expiry, and inactive afterward.
4. **Downtime expiry:** stop the server before expiry, restart after expiry, and verify admission is allowed without an administrative unban.
5. **Permanent bans:** verify permanent records remain active across restarts and clock changes.
6. **Enforcement:** verify new connections and reconnects are rejected while banned and accepted after expiry or explicit unban.
7. **Session race:** ban a connected subject and verify the session is revoked or rejected on its next validation.
8. **Failure handling:** simulate an unavailable or corrupt ban store and verify admission fails closed with an error, never a silent allow.
9. **Authorization and audit:** verify unauthorized changes fail and authorized changes produce an audit entry.

## Open Questions

- What identifier is authoritative for accounts across renames and device changes?
- Which storage backend and backup/replication guarantees are required?
- Should expired records be deleted, archived, or retained for audit, and for how long?
