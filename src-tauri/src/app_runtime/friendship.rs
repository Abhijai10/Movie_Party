use super::*;
use crate::friends::exchange::ExchangeError;
use crate::friends::{self, FriendshipState};
use crate::identity::identity_fingerprint;
use crate::storage::sqlite::{PrepareAcceptance, StoredFriend};

/// What accepting an invitation produced.
///
/// `status` is the honest part: `ACCEPTED` only after the other device signed an
/// acknowledgement for this nonce, `PENDING` while that has not happened.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceResult {
    pub friend: StoredFriend,
    pub status: String,
    /// A stable code explaining a pending result, for the UI to translate.
    pub detail: Option<String>,
    pub nonce: String,
}

impl crate::network::friend_channel::ExchangeHandler for AppRuntime {
    fn handle_acceptance(&self, frame: &str, peer: std::net::SocketAddr) -> Option<String> {
        self.answer_friend_acceptance(frame, peer)
    }
}

/// An invitation the user is being asked to decide on.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingInvite {
    pub nonce: String,
    pub display_name: String,
    pub peer_key: String,
    pub fingerprint: String,
    pub expires_at_ms: i64,
    /// A position we already hold on this identity, so an old link does not look
    /// like a fresh request from a stranger.
    pub known_state: Option<FriendshipState>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentInvite {
    /// Invitation id (128-bit random nonce). It is what the sender revokes and
    /// what a second acceptance is refused against.
    pub nonce: String,
    pub link: String,
    pub expires_at_ms: i64,
    /// Our own fingerprint, so the other person can read it back over any channel
    /// and confirm they are accepting this device rather than a look-alike.
    pub fingerprint: String,
}

/// An invitation link this device issued that nobody has answered yet. Its state
/// is "created", never "delivered": without a server there is no acknowledgement
/// to report until the other device accepts on its own.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingInvite {
    pub nonce: String,
    pub recipient_peer_key: Option<String>,
    pub recipient_name: Option<String>,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Default)]
struct PrivateInterfaceObservation {
    address: Option<std::net::Ipv4Addr>,
    unavailable_reads: u8,
}
impl PrivateInterfaceObservation {
    fn observe(
        &mut self,
        read: &crate::network::tailscale::TailscaleReadiness,
    ) -> Option<std::net::Ipv4Addr> {
        use crate::network::tailscale::{required_ipv4, TailscaleState};
        let next = required_ipv4(read).ok();
        // A transient CLI failure is not by itself proof of local disconnect.
        if next.is_none()
            && read.state == TailscaleState::DaemonUnavailable
            && self.address.is_some()
        {
            self.unavailable_reads = self.unavailable_reads.saturating_add(1);
            if self.unavailable_reads < 2 {
                return self.address;
            }
        } else {
            self.unavailable_reads = 0;
        }
        self.address = next;
        next
    }
}
#[derive(Default)]
struct FriendListenerSupervisor {
    server: Option<(
        std::net::Ipv4Addr,
        crate::network::friend_channel::FriendExchangeServer,
    )>,
}
impl FriendListenerSupervisor {
    async fn reconcile<
        F: std::future::Future<
            Output = Result<crate::network::friend_channel::FriendExchangeServer, String>,
        >,
    >(
        &mut self,
        address: Option<std::net::Ipv4Addr>,
        bind: impl FnOnce(std::net::Ipv4Addr) -> F,
    ) -> Result<(), String> {
        if self
            .server
            .as_ref()
            .is_some_and(|(ip, server)| Some(*ip) == address && server.running())
        {
            return Ok(());
        }
        drop(self.server.take()); // previous listener, admission gate and socket retire before replacement
        if let Some(ip) = address {
            self.server = Some((ip, bind(ip).await?));
        }
        Ok(())
    }
}

impl AppRuntime {
    /// Issue a signed invitation. The link is an offer; only the recipient's own
    /// acceptance makes it a friendship.
    pub async fn friend_invite_signed(&self) -> Result<SentInvite, String> {
        let now_ms = wall_now_ms();
        // A screen that mounts again hands out the link it already minted instead
        // of replacing it: the copy the user made stays valid until it is
        // answered, revoked or expires, and storage is the authority on all three.
        // This is answered before the Tailscale probe because a signed link that
        // already exists needs no network to be shown again.
        let cached = self
            .inner
            .issued_invite
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if let Some(cached) = cached {
            let still_live = self
                .lock()
                .db
                .as_ref()
                .and_then(|db| db.invite_exchange(&cached.nonce).ok().flatten())
                .is_some_and(|row| {
                    row.direction == "SENT"
                        && row.outcome == "PENDING"
                        && row.expires_at_ms > now_ms
                });
            if still_live {
                return Ok(cached);
            }
        }
        let status = crate::network::tailscale::detect_status()
            .await
            .map_err(|error| error.to_string())?;
        let readiness = crate::network::tailscale::readiness_from_status(status.clone());
        if !readiness.is_usable() && !crate::network::tailscale::dev_loopback_enabled() {
            return Err(readiness
                .stable_error()
                .unwrap_or_else(|| "MP-NET-TS-003 Tailscale is not ready".to_string()));
        }
        let own_name = status
            .device_name
            .filter(|name| name.contains('.'))
            .ok_or("MP-NET-TS-004 this device has no tailnet name yet".to_string())?;
        let peer_key = normalised_peer_key(&own_name);

        let identity = self.inner.identity();
        let display_name = {
            let state = self.lock();
            state
                .db
                .as_ref()
                .and_then(|db| db.get_identity().ok().flatten())
                .map(|record| record.display_name)
                .filter(|name| !name.trim().is_empty())
        }
        .unwrap_or_else(|| crate::network::tailscale::peer_display_name(&peer_key));

        let invite = friends::create_invite(
            &identity,
            &display_name,
            &peer_key,
            now_ms,
            friends::FRIEND_INVITE_TTL_MS,
        )
        .map_err(|error| error.to_string())?;
        let link = friends::encode_invite_link(&invite).map_err(|error| error.to_string())?;
        if let Some(db) = self.lock().db.clone() {
            db.record_friend_invite(&invite, "SENT", now_ms)
                .map_err(|error| error.to_string())?;
        }
        let sent = SentInvite {
            nonce: invite.nonce.clone(),
            fingerprint: identity_fingerprint(&invite.from_public_key)
                .map_err(|e| e.to_string())?,
            link,
            expires_at_ms: invite.expires_at_ms,
        };
        if let Ok(mut slot) = self.inner.issued_invite.lock() {
            *slot = Some(sent.clone());
        }
        Ok(sent)
    }

    /// Read an invitation **without changing anything**. A deep link handed over by
    /// the operating system is something to look at, not something to act on: this
    /// replaces the previous behaviour where arriving at the screen committed it.
    pub fn preview_friend_invite(&self, link: &str) -> Result<IncomingInvite, String> {
        let invite = friends::parse_invite_link(link).map_err(|error| error.to_string())?;
        let our_device_id = self.inner.identity().device_id;
        let verified = friends::verify_invite(
            &invite,
            &our_device_id,
            wall_now_ms(),
            &friends::InviteLedger::new(),
        )
        .map_err(|error| error.to_string())?;

        let now_ms = wall_now_ms();
        let peer_key = normalised_peer_key(&invite.from_peer_key);
        let known_state = self.trust_for(&invite.from_device_id, &invite.from_public_key);
        if let Some(db) = self.lock().db.clone() {
            // An invitation that was already answered is refused here rather than
            // offered for a decision that cannot be taken. The stored outcome is the
            // authority: a link pasted again after decline, revocation or acceptance
            // never reopens a door.
            match db.friend_invite_outcome(&invite.nonce) {
                Ok(Some(outcome)) if outcome != "PENDING" => {
                    return Err(if outcome == "EXPIRED" {
                        friends::FriendError::Expired.to_string()
                    } else {
                        friends::FriendError::Replayed.to_string()
                    });
                }
                Ok(_) => {}
                Err(error) => return Err(error.to_string()),
            }
            // Idempotent on the nonce: showing the same link twice cannot create a
            // second decision or extend anything.
            db.record_friend_invite(&invite, "RECEIVED", now_ms)
                .map_err(|error| error.to_string())?;
            // A newer invitation from the same device replaces the older ones still
            // waiting, so two live links from one person cannot both be accepted.
            let _ = db.supersede_older_invites(
                &invite.from_device_id,
                &invite.nonce,
                invite.issued_at_ms,
                now_ms,
            );
        }
        let warning = invitation_warning(known_state);
        Ok(IncomingInvite {
            nonce: verified.nonce,
            display_name: invite.from_display_name,
            peer_key,
            fingerprint: verified.fingerprint,
            expires_at_ms: invite.expires_at_ms,
            known_state,
            warning,
        })
    }

    /// Invitations addressed to this device that still await a decision. This is
    /// the offline/restart representation: it comes from storage, not from the
    /// link the user happens to still have in a chat.
    pub fn pending_friend_invites(&self) -> Vec<IncomingInvite> {
        let Some(db) = self.lock().db.clone() else {
            return Vec::new();
        };
        let Ok(rows) = db.pending_friend_invites(wall_now_ms()) else {
            return Vec::new();
        };
        rows.into_iter()
            .filter_map(|row| {
                let fingerprint = identity_fingerprint(&row.public_key).ok()?;
                let known_state = self.trust_for(&row.device_id, &row.public_key);
                Some(IncomingInvite {
                    nonce: row.nonce,
                    display_name: row.display_name,
                    peer_key: normalised_peer_key(&row.peer_key),
                    fingerprint,
                    expires_at_ms: row.expires_at_ms,
                    known_state,
                    warning: invitation_warning(known_state),
                })
            })
            .collect()
    }

    /// Accept an invitation, and make the acceptance mean something.
    ///
    /// A click is a local decision. This writes the contact in
    /// `AWAITING_CONFIRMATION`, asks the issuer's device over the private network,
    /// and promotes the contact only when the issuer signs back. An issuer that is
    /// offline leaves an honest pending state with a retry; a link its issuer
    /// withdrew is refused even though the link is still on this disk.
    pub async fn accept_friend_invitation(
        &self,
        nonce: String,
    ) -> Result<AcceptanceResult, String> {
        let now_ms = wall_now_ms();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let invite = db
            .friend_invite_row(&nonce)
            .map_err(|error| error.to_string())?
            .ok_or("MP-FRIEND-005 invite was already used or has been revoked")?;
        // Only an invitation addressed to this device can be accepted. Accepting
        // our own outgoing link would otherwise write a friendship with ourselves
        // from data we authored.
        if invite.direction != "RECEIVED" {
            return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string());
        }
        if invite.outcome != "PENDING" {
            return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string());
        }
        if now_ms >= invite.expires_at_ms {
            let _ = db.settle_friend_invite(&nonce, "EXPIRED", now_ms);
            return Err("MP-FRIEND-004 invite has expired".to_string());
        }
        if matches!(
            db.trust_for_identity(&invite.device_id, &invite.public_key)
                .map_err(|error| error.to_string())?,
            Some(FriendshipState::Blocked)
        ) {
            // A block is the user's earlier and more specific decision; an
            // accidental tap on a link they never meant to open must not overturn
            // it silently.
            return Err("MP-FRIEND-008 this identity is blocked".to_string());
        }

        let identity = self.inner.identity();
        let (own_peer_key, display_name) = self.own_acceptance_identity().await;
        match db
            .prepare_friend_acceptance(
                &nonce,
                &identity.device_id,
                &identity.public_key_base64(),
                own_peer_key.as_deref().unwrap_or_default(),
                &display_name,
                now_ms,
            )
            .map_err(|error| error.to_string())?
        {
            PrepareAcceptance::Ready => {}
            PrepareAcceptance::Settled => {
                return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string())
            }
            PrepareAcceptance::IdentityConflict => {
                return Err(ExchangeError::IdentityConflict.code())
            }
        }

        let Some(own_peer_key) = own_peer_key.filter(|key| !key.is_empty()) else {
            // No tailnet name means their device has no address to answer from.
            // The contact stays pending and a later retry can finish it.
            return self.acceptance_result(
                &db,
                &nonce,
                "PENDING",
                Some("MP-NET-TS-004 this device has no tailnet name yet".to_string()),
            );
        };
        let Some(address) = self.exchange_address_for(&invite.peer_key).await else {
            return self.acceptance_result(
                &db,
                &nonce,
                "PENDING",
                Some(
                    "MP-FRIEND-015 the sender's device is not on your tailnet right now"
                        .to_string(),
                ),
            );
        };
        let target = crate::friends::handshake::AcceptanceTarget {
            nonce: &nonce,
            issuer_device_id: &invite.device_id,
            issuer_public_key: &invite.public_key,
            expires_at_ms: invite.expires_at_ms,
        };
        let outcome = crate::friends::handshake::run_acceptance(
            &db,
            &identity,
            target,
            &own_peer_key,
            &display_name,
            address,
            now_ms,
        )
        .await;
        self.finish_friend_acceptance(
            &db,
            &nonce,
            invite.issued_at_ms,
            &invite.device_id,
            outcome,
            now_ms,
        )
    }

    /// Ask the issuer again about an acceptance that is still unconfirmed.
    ///
    /// Safe to call as often as the UI likes: the invitation row carries the
    /// attempt count, the issuer applies at most one acceptance, and every failure
    /// leaves the same pending state it found.
    pub async fn retry_friend_acceptance(&self, nonce: String) -> Result<AcceptanceResult, String> {
        let now_ms = wall_now_ms();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let row = db
            .invite_exchange(&nonce)
            .map_err(|error| error.to_string())?
            .ok_or("MP-FRIEND-005 invite was already used or has been revoked")?;
        if row.direction != "RECEIVED"
            || row.outcome != "PENDING"
            || row.acceptor_device_id.is_none()
        {
            return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string());
        }
        if now_ms >= row.expires_at_ms {
            let _ = db.settle_friend_invite(&nonce, "EXPIRED", now_ms);
            return Err("MP-FRIEND-004 invite has expired".to_string());
        }
        let identity = self.inner.identity();
        let (own_peer_key, display_name) = self.own_acceptance_identity().await;
        let Some(own_peer_key) = own_peer_key.filter(|key| !key.is_empty()) else {
            return self.acceptance_result(
                &db,
                &nonce,
                "PENDING",
                Some("MP-NET-TS-004 this device has no tailnet name yet".to_string()),
            );
        };
        // Re-preparing updates the attempt count and keeps the stored acceptance
        // claim; it never settles the row.
        let _ = db
            .prepare_friend_acceptance(
                &nonce,
                &identity.device_id,
                &identity.public_key_base64(),
                &own_peer_key,
                &display_name,
                now_ms,
            )
            .map_err(|error| error.to_string())?;
        let Some(address) = self.exchange_address_for(&row.issuer_peer_key).await else {
            return self.acceptance_result(
                &db,
                &nonce,
                "PENDING",
                Some(
                    "MP-FRIEND-015 the sender's device is not on your tailnet right now"
                        .to_string(),
                ),
            );
        };
        let target = crate::friends::handshake::AcceptanceTarget {
            nonce: &row.nonce,
            issuer_device_id: &row.issuer_device_id,
            issuer_public_key: &row.issuer_public_key,
            expires_at_ms: row.expires_at_ms,
        };
        let outcome = crate::friends::handshake::run_acceptance(
            &db,
            &identity,
            target,
            &own_peer_key,
            if row
                .acceptor_display_name
                .as_deref()
                .unwrap_or_default()
                .is_empty()
            {
                &display_name
            } else {
                row.acceptor_display_name.as_deref().unwrap_or_default()
            },
            address,
            now_ms,
        )
        .await;
        self.finish_friend_acceptance(
            &db,
            &nonce,
            row.issued_at_ms,
            &row.issuer_device_id,
            outcome,
            now_ms,
        )
    }

    fn finish_friend_acceptance(
        &self,
        db: &crate::storage::sqlite::MoviePartyDb,
        nonce: &str,
        issued_at_ms: i64,
        issuer_device_id: &str,
        outcome: crate::friends::handshake::RecipientOutcome,
        now_ms: i64,
    ) -> Result<AcceptanceResult, String> {
        use crate::friends::handshake::RecipientOutcome;
        match outcome {
            RecipientOutcome::Accepted { .. } => {
                // A newer link from the same person replaces older pending ones:
                // two live links must not both be acceptable.
                let _ = db.supersede_older_invites(issuer_device_id, nonce, issued_at_ms, now_ms);
                self.acceptance_result(db, nonce, "ACCEPTED", None)
            }
            RecipientOutcome::Pending { detail } => {
                self.acceptance_result(db, nonce, "PENDING", Some(detail))
            }
            RecipientOutcome::Refused { code } => Err(code),
        }
    }

    fn acceptance_result(
        &self,
        db: &crate::storage::sqlite::MoviePartyDb,
        nonce: &str,
        status: &str,
        detail: Option<String>,
    ) -> Result<AcceptanceResult, String> {
        let invite = db
            .friend_invite_row(nonce)
            .map_err(|error| error.to_string())?
            .ok_or("MP-FRIEND-005 invite was already used or has been revoked")?;
        let peer_key = normalised_peer_key(&invite.peer_key);
        self.list_friends()
            .into_iter()
            .find(|friend| friend.peer_key == peer_key)
            .map(|friend| AcceptanceResult {
                friend,
                status: status.to_string(),
                detail,
                nonce: nonce.to_string(),
            })
            .ok_or_else(|| "MP-FRIEND-005 invite was already used or has been revoked".to_string())
    }

    /// This device's tailnet name and the label to put in a signed acceptance.
    async fn own_acceptance_identity(&self) -> (Option<String>, String) {
        #[cfg(test)]
        if let Some(key) = EXCHANGE_TEST_SEAM
            .lock()
            .ok()
            .and_then(|seam| seam.own_peer_key.clone())
        {
            return (Some(key), "Recipient".to_string());
        }
        let status = crate::network::tailscale::detect_status().await.ok();
        let own = status
            .as_ref()
            .and_then(|status| status.device_name.clone())
            .filter(|name| name.contains('.'))
            .map(|name| normalised_peer_key(&name));
        let display_name = {
            let state = self.lock();
            state
                .db
                .as_ref()
                .and_then(|db| db.get_identity().ok().flatten())
                .map(|record| record.display_name)
                .filter(|name| !name.trim().is_empty())
        }
        .or_else(|| {
            own.as_ref()
                .map(|key| crate::network::tailscale::peer_display_name(key))
        })
        .unwrap_or_else(|| "This device".to_string());
        (own, display_name)
    }

    /// The live address of the friend exchange listener on a peer, resolved from
    /// the tailnet each time. A changed address is picked up because nothing is
    /// cached here: the invitation carries a name, not an address.
    async fn exchange_address_for(&self, peer_key: &str) -> Option<std::net::SocketAddr> {
        #[cfg(test)]
        if let Some(address) = EXCHANGE_TEST_SEAM.lock().ok().and_then(|seam| seam.address) {
            return Some(address);
        }
        let wanted = normalised_peer_key(peer_key);
        let status = crate::network::tailscale::detect_status().await.ok()?;
        let ip = status
            .peers
            .iter()
            .find(|peer| normalised_peer_key(&peer.dns_name) == wanted)
            .and_then(|peer| peer.usable_ipv4())?;
        Some(std::net::SocketAddr::from((
            ip,
            crate::friends::exchange::EXCHANGE_PORT,
        )))
    }

    /// One native, private-only status observation shared by desktop
    /// readiness and endpoint reconciliation. Do not spawn duplicate CLI
    /// probes for every UI poll; no lock on the room crosses the await.
    pub async fn read_private_readiness(&self) -> crate::network::tailscale::TailscaleReadiness {
        let mut cached = self.inner.private_readiness.lock().await;
        if let Some((when, value)) = &*cached {
            if when.elapsed() < Duration::from_secs(3) {
                return value.clone();
            }
        }
        let value = crate::network::tailscale::local_readiness().await;
        *cached = Some((Instant::now(), value.clone()));
        value
    }

    /// Answer one inbound acceptance. Called by the listener; `None` (no reply)
    /// for anything that does not authenticate.
    pub fn answer_friend_acceptance(
        &self,
        frame: &str,
        peer: std::net::SocketAddr,
    ) -> Option<String> {
        let db = self.lock().db.clone()?;
        let identity = self.inner.identity();
        crate::friends::handshake::answer_acceptance(
            &db,
            &identity,
            frame,
            wall_now_ms(),
            Some(&peer.ip().to_string()),
        )
    }

    /// Serve the friend exchange on `address` until the returned server is
    /// dropped. Tests bind loopback; the app binds the tailnet address.
    pub async fn serve_friend_exchanges_at(
        &self,
        address: std::net::SocketAddr,
    ) -> Result<crate::network::friend_channel::FriendExchangeServer, String> {
        let handler: std::sync::Arc<dyn crate::network::friend_channel::ExchangeHandler> =
            std::sync::Arc::new(self.clone());
        crate::network::friend_channel::FriendExchangeServer::bind(address, handler)
            .await
            .map_err(|error| error.to_string())
    }

    /// One process-owned supervisor, not a global "started forever" bit.
    /// A path change at the same private address leaves listeners untouched.
    pub fn spawn_friend_exchange_listener(&self) -> bool {
        let mut state = self.lock();
        if state.shutting_down
            || state
                .friend_task
                .as_ref()
                .is_some_and(|task| !task.inner().is_finished())
        {
            return false;
        }
        let runtime = self.clone();
        state.friend_task = Some(tauri::async_runtime::spawn(async move {
            let mut friends = FriendListenerSupervisor::default();
            let mut observation = PrivateInterfaceObservation::default();
            loop {
                if runtime.lock().shutting_down {
                    break;
                }
                let read = runtime.read_private_readiness().await;
                let current = if crate::network::tailscale::dev_loopback_enabled() {
                    Some(std::net::Ipv4Addr::LOCALHOST)
                } else {
                    observation.observe(&read)
                };
                runtime.reconcile_private_interface(current);
                if let Err(_error) = friends
                    .reconcile(current, |ip| {
                        runtime.serve_friend_exchanges_at(std::net::SocketAddr::from((
                            ip,
                            crate::friends::exchange::EXCHANGE_PORT,
                        )))
                    })
                    .await
                {
                    tracing::debug!("friend exchange waits for a usable private endpoint");
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }));
        true
    }

    /// Actual native authoritative private interface only. Never open a
    /// listener on a LAN/public address as a recovery strategy.
    pub(super) fn reconcile_private_interface(&self, address: Option<std::net::Ipv4Addr>) {
        let address = address.filter(|ip| {
            crate::network::tailscale::is_usable_tailscale_ipv4(*ip)
                || (ip.is_loopback()
                    && (cfg!(test) || crate::network::tailscale::dev_loopback_enabled()))
        });
        let events = self.inner.room_event_guard();
        let (recover, is_guest, gained, rebind) = {
            let mut s = self.lock();
            if s.shutting_down {
                return;
            }
            let previous = s.private_network_address.replace(address);
            let lost = previous.is_some_and(|p| p.is_some() && p != address);
            let gained = address.is_some() && previous != Some(address);
            let live = Self::has_live_room(&s);
            let guest = !Self::is_host_role(&s);
            let host_changed = live
                && !guest
                && s.host_session.as_ref().is_some_and(|session| {
                    session.available
                        && (session.server_handle.is_finished()
                            || address.map(std::net::IpAddr::V4) != Some(session.bound_addr.ip()))
                });
            if host_changed {
                if let Some(control) = &s.member_control {
                    control.suspend_admissions();
                }
                if let Some(session) = s.host_session.as_mut() {
                    session.available = false;
                }
            }
            let recover = (live && (host_changed || (guest && s.client.is_some() && lost)))
                .then(|| PlaybackIntentScope::capture(&s));
            let rebind = live
                && !guest
                && address.is_some()
                && s.host_session
                    .as_ref()
                    .is_some_and(|session| !session.available);
            (recover, guest, gained, rebind)
        };
        drop(events);
        if let Some(owner) = recover {
            self.recover_discontinuous_room(owner, FailureEvent::TailscaleDisconnect);
        }
        if rebind {
            if let Some(ip) = address {
                self.restore_private_host_address(ip);
            }
        }
        if is_guest && gained {
            let _events = self.inner.room_event_guard();
            if self.lock().client.is_none() {
                self.spawn_reconnect_worker();
            }
        }
        // The phone lifecycle owns its own lock and rotates B's opaque
        // listener instance. Do not hold the room lock while draining readers.
        self.reconcile_mobile_address(address);
    }

    pub(super) fn restore_private_host_address(&self, address: std::net::Ipv4Addr) {
        let _events = self.inner.room_event_guard();
        let (owner, control, previous, mut invite) = {
            let s = self.lock();
            if s.shutting_down || s.private_network_address != Some(Some(address)) {
                return;
            }
            let (Some(host), Some(control), Some(invite)) = (
                s.host_session.as_ref(),
                s.member_control.as_ref(),
                s.invite.as_ref(),
            ) else {
                return;
            };
            if host.available {
                return;
            }
            if host.server_handle.is_finished() {
                drop(s);
                self.lock().error = Some(
                    "The room listener stopped. End this room and create a new private invitation."
                        .into(),
                );
                self.inner.emit(self.snapshot());
                return;
            }
            (
                PlaybackIntentScope::capture(&s),
                control.clone(),
                host.bound_addr,
                invite.clone(),
            )
        };
        let next = if previous.ip() == std::net::IpAddr::V4(address) {
            Ok(previous)
        } else {
            control
                .rebind_private(address, previous.port())
                .or_else(|_| control.rebind_private(address, 0))
        };
        let next = match next {
            Ok(next) => next,
            Err(_) => {
                self.lock().error = Some("Waiting for a usable private room listener.".into());
                self.inner.emit(self.snapshot());
                return;
            }
        };
        invite.host_ip = address.to_string();
        invite.host_port = next.port();
        let Ok(url) = crate::room::encode_invite(&invite) else {
            return;
        };
        let mut s = self.lock();
        if !owner.owns(&s) || s.private_network_address != Some(Some(address)) {
            return;
        }
        let Some(host) = s.host_session.as_mut() else {
            return;
        };
        host.bound_addr = next;
        host.invite_url = url;
        host.available = true;
        s.invite = Some(invite);
        control.resume_admissions();
        s.error = None;
        s.network.path = "Private room access restored; waiting for fresh member readiness".into();
        if s.screen == "LOBBY" && s.peers.is_empty() {
            s.room_state = RoomState::WaitingForGuest;
            s.sync_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply_coordinator_state(false, false, "WAITING_FOR_GUEST");
        }
        sync_room_snapshot(&mut s);
        let snapshot = snapshot_from_state(&s);
        drop(s);
        self.inner.emit(snapshot);
    }

    pub fn decline_friend_invitation(&self, nonce: String) -> Result<(), String> {
        let now_ms = wall_now_ms();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let invite = db
            .friend_invite_row(&nonce)
            .map_err(|error| error.to_string())?
            .ok_or("MP-FRIEND-005 invite was already used or has been revoked")?;
        // Declining is the recipient's act; a SENT row is not ours to decline.
        if invite.direction != "RECEIVED" {
            return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string());
        }
        if !db
            .settle_friend_invite(&nonce, "DECLINED", now_ms)
            .map_err(|error| error.to_string())?
        {
            // Declining something already decided would report a success that
            // changed nothing, so it is refused exactly like a second acceptance.
            return Err("MP-FRIEND-005 invite was already used or has been revoked".to_string());
        }
        Ok(())
    }

    /// Withdraw an invitation link this device issued. Only a pending outgoing
    /// row can be revoked. The link itself is a bearer token delivered through the
    /// user's own messaging app, so this closes the local record and refuses
    /// reuse; it cannot recall a copy somebody already has.
    pub fn revoke_friend_invite(&self, nonce: &str) -> Result<(), String> {
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        if db
            .revoke_sent_invite(nonce, wall_now_ms())
            .map_err(|error| error.to_string())?
        {
            Ok(())
        } else {
            Err("MP-FRIEND-005 invite was already used or has been revoked".to_string())
        }
    }

    /// Invitation links this device issued that are still open, newest first.
    pub fn outgoing_friend_invites(&self) -> Vec<OutgoingInvite> {
        let Some(db) = self.lock().db.clone() else {
            return Vec::new();
        };
        let Ok(rows) = db.outgoing_friend_invites(wall_now_ms()) else {
            return Vec::new();
        };
        let solved = self.list_friends();
        rows.into_iter()
            .map(|row| {
                let recipient_name = row.recipient_peer_key.as_ref().and_then(|key| {
                    solved
                        .iter()
                        .find(|friend| &friend.peer_key == key)
                        .map(|friend| friend.display_name.clone())
                });
                OutgoingInvite {
                    nonce: row.nonce,
                    recipient_peer_key: row.recipient_peer_key,
                    recipient_name,
                    issued_at_ms: row.issued_at_ms,
                    expires_at_ms: row.expires_at_ms,
                }
            })
            .collect()
    }

    /// Every friendship position at once, keyed by peer address. The status UI
    /// needs all of them per refresh, and asking per row would multiply a round
    /// trip for no reason.
    pub fn friendship_states(&self) -> Vec<(String, FriendshipState)> {
        let keys: Vec<String> = self
            .list_friends()
            .into_iter()
            .map(|f| f.peer_key)
            .collect();
        let db = match self.lock().db.clone() {
            Some(db) => db,
            None => return Vec::new(),
        };
        keys.into_iter()
            .filter_map(|key| {
                db.friendship_state(&key)
                    .ok()
                    .flatten()
                    .map(|state| (key, state))
            })
            .collect()
    }

    pub fn block_friend(&self, peer_key: &str) -> Result<FriendshipState, String> {
        self.set_trust(peer_key, FriendshipState::Blocked)
    }

    pub fn unblock_friend(&self, peer_key: &str) -> Result<FriendshipState, String> {
        // Unblocking lands on `REMOVED`, not on friendship: lifting a block is not
        // the same act as re-accepting a device.
        self.set_trust(peer_key, FriendshipState::Removed)
    }

    /// Removal records a position instead of deleting the row, so the revocation
    /// outlives the link that created it.
    pub fn remove_friend_trust(&self, peer_key: &str) -> Result<FriendshipState, String> {
        self.set_trust(peer_key, FriendshipState::Removed)
    }

    pub fn friendship_state(&self, peer_key: &str) -> Option<FriendshipState> {
        self.lock()
            .db
            .as_ref()
            .and_then(|db| db.friendship_state(&normalised_peer_key(peer_key)).ok())
            .flatten()
    }

    fn set_trust(&self, peer_key: &str, state: FriendshipState) -> Result<FriendshipState, String> {
        let now_ms = wall_now_ms();
        let db = self
            .lock()
            .db
            .clone()
            .ok_or_else(|| "MP-STORE-001 no database".to_string())?;
        let key = normalised_peer_key(peer_key);
        if !self.list_friends().iter().any(|f| f.peer_key == key) {
            return Err("MP-FRIEND-012 no saved friend with that address".to_string());
        }
        db.set_friend_trust_state(&key, state, now_ms)
            .map_err(|error| error.to_string())?;
        Ok(state)
    }

    fn trust_for(&self, device_id: &str, public_key: &str) -> Option<FriendshipState> {
        self.lock()
            .db
            .as_ref()
            .and_then(|db| db.trust_for_identity(device_id, public_key).ok())
            .flatten()
    }
}

pub(crate) fn normalised_peer_key(value: &str) -> String {
    format!("{}.", value.trim().trim_end_matches('.'))
}

/// Test-only seam: the in-process runtime tests cannot resolve a real tailnet, and
/// a fake resolver in production code would be a lie about how the address is
/// found. Tests that want the full handshake bind a loopback listener and say
/// where it is, plus the name this device would have on a tailnet.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct ExchangeTestSeam {
    pub own_peer_key: Option<String>,
    pub address: Option<std::net::SocketAddr>,
}

#[cfg(test)]
pub(crate) static EXCHANGE_TEST_SEAM: std::sync::Mutex<ExchangeTestSeam> =
    std::sync::Mutex::new(ExchangeTestSeam {
        own_peer_key: None,
        address: None,
    });

/// Bind a loopback listener on `inviter` and run the recipient's acceptance
/// against it. Shared by the runtime suites, which otherwise cannot reach a
/// tailnet from a unit test.
#[cfg(test)]
pub(crate) async fn accept_over_loopback_for_tests(
    inviter: &AppRuntime,
    recipient: &AppRuntime,
    nonce: String,
) -> Result<AcceptanceResult, String> {
    // The seam is process-global and tokio tests run in parallel. Holding this
    // for the whole handshake keeps two tests from overwriting each other's
    // listener address or identity between `seam.address = …` and the dial.
    static SEAM_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _serial = SEAM_SERIAL.lock().await;
    let server = inviter
        .serve_friend_exchanges_at(std::net::SocketAddr::from((
            std::net::Ipv4Addr::LOCALHOST,
            0,
        )))
        .await
        .expect("friend exchange listener");
    {
        let mut seam = EXCHANGE_TEST_SEAM.lock().expect("seam");
        seam.own_peer_key = Some("recipient-mac.tailc930b7.ts.net.".to_string());
        seam.address = Some(server.local_addr());
    }
    let result = recipient.accept_friend_invitation(nonce).await;
    {
        let mut seam = EXCHANGE_TEST_SEAM.lock().expect("seam");
        seam.own_peer_key = None;
        seam.address = None;
    }
    server.shutdown();
    result
}

/// What the review card says about a device we already hold a position on. The
/// fingerprint is the identity; a familiar name is not.
fn invitation_warning(state: Option<FriendshipState>) -> Option<String> {
    match state {
        Some(FriendshipState::Blocked) => Some(
            "You blocked this device. Accepting will not lift that block by itself.".to_string(),
        ),
        Some(FriendshipState::Removed) => Some(
            "You removed this device before. Its identity key matches, so it is the same device."
                .to_string(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_runtime::AppRuntime;

    /// Invites are verified against the real clock, so test invitations have to
    /// be built from it rather than from a fixed instant.
    fn now() -> i64 {
        wall_now_ms()
    }
    const PEER: &str = "priya-mac.tailc930b7.ts.net";

    /// A link from `runtime`, built without touching the network. The invitation
    /// is recorded as SENT when the runtime has a database, because the acceptance
    /// exchange asks the issuer's own ledger whether the link is still open.
    fn link_from(runtime: &AppRuntime, now_ms: i64) -> String {
        let invite = invite_from(runtime, now_ms);
        if let Some(db) = runtime.lock().db.clone() {
            let _ = db.record_friend_invite(&invite, "SENT", now_ms);
        }
        friends::encode_invite_link(&invite).expect("link")
    }

    fn invite_from(runtime: &AppRuntime, now_ms: i64) -> friends::FriendInvite {
        friends::create_invite(
            &runtime.device_identity_for_test(),
            "Priya",
            PEER,
            now_ms,
            friends::FRIEND_INVITE_TTL_MS,
        )
        .expect("invite")
    }

    fn runtime_pair() -> (AppRuntime, AppRuntime) {
        (AppRuntime::new(), AppRuntime::new())
    }

    fn with_db(runtime: &AppRuntime) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mp-friendship-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        runtime.init_db_at_path(&dir.join("mp.db"));
        assert!(
            runtime.lock().db.is_some(),
            "the test database did not open"
        );
        dir
    }

    /// Run the real reciprocal exchange between two in-process runtimes over
    /// loopback: signed acceptance out, signed acknowledgement back, storage
    /// applied on both sides. The inviter must already hold a database — its
    /// ledger is what decides whether the invitation is still open.
    async fn accept_over_loopback(
        inviter: &AppRuntime,
        recipient: &AppRuntime,
        nonce: String,
    ) -> Result<AcceptanceResult, String> {
        accept_over_loopback_for_tests(inviter, recipient, nonce).await
    }

    #[test]
    fn previewing_a_link_changes_nothing_at_all() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let link = link_from(&inviter, now());

        let preview = recipient.preview_friend_invite(&link).expect("preview");
        assert_eq!(preview.display_name, "Priya");
        assert_eq!(preview.peer_key, format!("{PEER}."));
        assert!(preview.fingerprint.starts_with("MP-"));
        assert_eq!(preview.known_state, None);
        // The regression this step exists for: reading an offer must not create
        // a friend.
        assert!(recipient.list_friends().is_empty(), "preview committed it");
        assert_eq!(recipient.pending_friend_invites().len(), 1);
        // Showing the same link twice is not two requests.
        recipient.preview_friend_invite(&link).expect("re-preview");
        assert_eq!(recipient.pending_friend_invites().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn acceptance_creates_the_friendship_and_binds_the_identity() {
        let (inviter, recipient) = runtime_pair();
        let inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let link = link_from(&inviter, now());
        let preview = recipient.preview_friend_invite(&link).expect("preview");
        let accepted = accept_over_loopback(&inviter, &recipient, preview.nonce.clone())
            .await
            .expect("accept");
        assert_eq!(accepted.status, "ACCEPTED");
        let friend = accepted.friend;
        assert_eq!(friend.peer_key, format!("{PEER}."));
        assert_eq!(friend.display_name, "Priya");
        // A link is not a ping: acceptance claims no verification.
        assert_eq!(friend.last_verified_at_ms, None);
        assert_eq!(
            recipient.friendship_state(&friend.peer_key),
            Some(FriendshipState::Accepted)
        );
        let stored = recipient.lock().db.clone().expect("db");
        let row = stored
            .friend_invite_row(&preview.nonce)
            .expect("read")
            .expect("row");
        assert_eq!(row.outcome, "ACCEPTED");
        assert_eq!(row.device_id, inviter.device_identity_for_test().device_id);
        // The issuer wrote the friendship too: this is mutual, not local.
        assert_eq!(
            inviter.friendship_state("recipient-mac.tailc930b7.ts.net."),
            Some(FriendshipState::Accepted)
        );
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(inviter_dir).ok();
    }

    #[tokio::test]
    async fn a_decision_can_be_taken_once_and_only_once() {
        let (inviter, recipient) = runtime_pair();
        let inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let nonce = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview")
            .nonce;
        accept_over_loopback(&inviter, &recipient, nonce.clone())
            .await
            .expect("first");
        for reason in [
            recipient
                .accept_friend_invitation(nonce.clone())
                .await
                .unwrap_err(),
            recipient
                .decline_friend_invitation(nonce.clone())
                .unwrap_err(),
        ] {
            assert!(reason.contains("MP-FRIEND-005"), "said: {reason}");
        }
        assert_eq!(recipient.list_friends().len(), 1);
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(inviter_dir).ok();
    }

    /// M24A: Tailscale can come online after the invitation was issued, so the
    /// exchange listener starts late. The acceptance attempt made before it is
    /// up must stay pending (with a stable reason), and the same invitation
    /// must settle exactly once when the listener appears.
    #[tokio::test]
    async fn an_acceptance_waits_out_a_late_exchange_listener() {
        let (inviter, recipient) = runtime_pair();
        let inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let link = link_from(&inviter, now());
        let preview = recipient.preview_friend_invite(&link).expect("preview");

        // No listener, no tailnet name: the click is kept as a pending claim,
        // not settled and not lost.
        let early = recipient
            .accept_friend_invitation(preview.nonce.clone())
            .await
            .expect("the click is recorded, not failed");
        assert_eq!(early.status, "PENDING");
        assert!(
            early.detail.as_deref().is_some_and(|detail| {
                detail.starts_with("MP-NET-TS") || detail.starts_with("MP-FRIEND-015")
            }),
            "pending reason should name the missing private path: {:?}",
            early.detail
        );
        assert_eq!(
            recipient.friendship_state(&format!("{PEER}.")),
            Some(FriendshipState::AwaitingConfirmation),
            "the click reserves the contact but creates no friend yet"
        );
        let db = recipient.lock().db.clone().expect("db");
        assert_eq!(
            db.friend_invite_row(&preview.nonce)
                .expect("read")
                .expect("row")
                .outcome,
            "PENDING",
            "the early attempt must not close the invitation"
        );

        // The listener comes up; the pending invitation settles.
        let accepted = accept_over_loopback(&inviter, &recipient, preview.nonce.clone())
            .await
            .expect("late listener still accepts");
        assert_eq!(accepted.status, "ACCEPTED");
        assert_eq!(
            recipient.friendship_state(&format!("{PEER}.")),
            Some(FriendshipState::Accepted)
        );
        assert_eq!(recipient.list_friends().len(), 1);

        // And the same invitation cannot be delivered twice.
        let duplicate = recipient
            .retry_friend_acceptance(preview.nonce.clone())
            .await
            .unwrap_err();
        assert!(duplicate.contains("MP-FRIEND-005"), "said: {duplicate}");
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(inviter_dir).ok();
    }

    #[tokio::test]
    async fn declining_closes_the_door_without_creating_a_friend() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let nonce = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview")
            .nonce;
        recipient
            .decline_friend_invitation(nonce.clone())
            .expect("decline");
        assert!(recipient.list_friends().is_empty());
        assert!(recipient.pending_friend_invites().is_empty());
        assert!(recipient.accept_friend_invitation(nonce).await.is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn an_expired_invitation_cannot_be_accepted_even_from_its_own_row() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let nonce = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview")
            .nonce;
        // Time passes for real in production; moving the record back reaches the
        // same state an acceptance has to survive.
        recipient
            .lock()
            .db
            .clone()
            .expect("db")
            .execute_sql_for_test("UPDATE friend_invites SET expires_at_ms = 1")
            .expect("age the invite");
        assert_eq!(
            recipient
                .accept_friend_invitation(nonce.clone())
                .await
                .unwrap_err(),
            "MP-FRIEND-004 invite has expired"
        );
        assert_eq!(
            recipient
                .lock()
                .db
                .clone()
                .expect("db")
                .friend_invite_row(&nonce)
                .expect("read")
                .expect("row")
                .outcome,
            "EXPIRED",
            "an expired invite stayed open for a later retry"
        );
        assert!(recipient.list_friends().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_block_outranks_a_link_that_arrives_after_it() {
        let (inviter, recipient) = runtime_pair();
        let inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let preview = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview");
        accept_over_loopback(&inviter, &recipient, preview.nonce.clone())
            .await
            .expect("accept");
        recipient.block_friend(&preview.peer_key).expect("block");
        assert_eq!(
            recipient.friendship_state(&preview.peer_key),
            Some(FriendshipState::Blocked)
        );

        let again = recipient
            .preview_friend_invite(&link_from(&inviter, now() + 1_000))
            .expect("preview");
        assert_eq!(again.known_state, Some(FriendshipState::Blocked));
        assert!(again.warning.expect("a warning").contains("blocked"));
        assert_eq!(
            recipient
                .accept_friend_invitation(again.nonce)
                .await
                .unwrap_err(),
            "MP-FRIEND-008 this identity is blocked"
        );
        // Unblocking lands on REMOVED: the peer has to invite again.
        recipient
            .unblock_friend(&preview.peer_key)
            .expect("unblock");
        assert_eq!(
            recipient.friendship_state(&preview.peer_key),
            Some(FriendshipState::Removed)
        );
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(inviter_dir).ok();
    }

    #[tokio::test]
    async fn removal_leaves_a_position_a_stale_link_cannot_silently_undo() {
        let (inviter, recipient) = runtime_pair();
        let inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let preview = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview");
        accept_over_loopback(&inviter, &recipient, preview.nonce.clone())
            .await
            .expect("accept");
        recipient
            .remove_friend_trust(&preview.peer_key)
            .expect("remove");
        assert_eq!(
            recipient.friendship_state(&preview.peer_key),
            Some(FriendshipState::Removed)
        );
        // The row keeps the identity, which is what makes the warning possible:
        // a hard delete would have forgotten who this was.
        let again = recipient
            .preview_friend_invite(&link_from(&inviter, now() + 2_000))
            .expect("preview");
        assert_eq!(again.known_state, Some(FriendshipState::Removed));
        assert!(again.warning.expect("a warning").contains("same device"));
        std::fs::remove_dir_all(inviter_dir).ok();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn actions_on_an_unknown_peer_are_refused_rather_than_inventing_one() {
        let (_, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        for reason in [
            recipient.block_friend("nobody.ts.net").unwrap_err(),
            recipient.remove_friend_trust("nobody.ts.net").unwrap_err(),
        ] {
            assert!(reason.contains("MP-FRIEND-012"), "said: {reason}");
        }
        assert!(recipient.list_friends().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn accepting_your_own_invitation_is_refused() {
        let (only, _) = runtime_pair();
        let dir = with_db(&only);
        assert!(
            only.preview_friend_invite(&link_from(&only, now()))
                .unwrap_err()
                .contains("MP-FRIEND-009"),
            "a self-addressed invite was offered for acceptance"
        );
        assert!(only.list_friends().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_link_from_the_previous_build_is_named_as_too_old() {
        let (_, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let legacy = format!(
            "movieparty://friend/{}",
            crate::network::tailscale::base64url_encode(
                br#"{"n":"Priya","pk":"priya-mac.tailc930b7.ts.net"}"#
            )
        );
        assert!(
            recipient
                .preview_friend_invite(&legacy)
                .unwrap_err()
                .contains("send a new invite"),
            "an unsigned link was still treated as an invitation"
        );
        assert!(recipient.list_friends().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_revoked_link_is_refused_and_disappears_from_the_issued_list() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&inviter);
        let recipient_dir = with_db(&recipient);
        let db = inviter.lock().db.clone().expect("db");
        let invite = invite_from(&inviter, now());
        db.record_friend_invite(&invite, "SENT", now())
            .expect("record");

        let issued = inviter.outgoing_friend_invites();
        assert_eq!(issued.len(), 1);
        assert_eq!(issued[0].nonce, invite.nonce);

        inviter.revoke_friend_invite(&invite.nonce).expect("revoke");
        assert!(inviter.outgoing_friend_invites().is_empty());
        // Revoking something already revoked is a claim of success that changed
        // nothing, so it is refused.
        assert!(inviter.revoke_friend_invite(&invite.nonce).is_err());

        // The same link pasted at a receiver after the sender withdrew it cannot
        // be refused remotely without a server, but it never becomes a friendship.
        let received = recipient
            .preview_friend_invite(&friends::encode_invite_link(&invite).expect("link"))
            .expect("preview");
        recipient
            .decline_friend_invitation(received.nonce)
            .expect("decline");
        assert!(recipient.list_friends().is_empty());
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(recipient_dir).ok();
    }

    #[tokio::test]
    async fn our_own_outgoing_row_cannot_be_accepted_as_a_friendship() {
        let (only, _) = runtime_pair();
        let dir = with_db(&only);
        let db = only.lock().db.clone().expect("db");
        let invite = invite_from(&only, now());
        db.record_friend_invite(&invite, "SENT", now())
            .expect("record");
        let reason = only
            .accept_friend_invitation(invite.nonce.clone())
            .await
            .unwrap_err();
        assert!(reason.contains("MP-FRIEND-005"), "said: {reason}");
        assert!(only.list_friends().is_empty());
        assert!(only.decline_friend_invitation(invite.nonce).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_answered_link_is_not_offered_again() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let link = link_from(&inviter, now());
        let preview = recipient.preview_friend_invite(&link).expect("preview");
        recipient
            .decline_friend_invitation(preview.nonce)
            .expect("decline");
        let reason = recipient.preview_friend_invite(&link).unwrap_err();
        assert!(reason.contains("MP-FRIEND-005"), "said: {reason}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn interrupted_acceptance_is_completed_without_consuming_it_twice() {
        let (inviter, recipient) = runtime_pair();
        let dir = with_db(&recipient);
        let preview = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview");
        // A row that says ACCEPTED with no friend used to be repaired by
        // re-accepting. The acceptance now writes both in one transaction, so this
        // state can only come from a foreign or damaged database — and the honest
        // answer is to refuse rather than to invent the missing friendship.
        recipient
            .lock()
            .db
            .clone()
            .expect("db")
            .execute_sql_for_test("UPDATE friend_invites SET outcome = 'ACCEPTED'")
            .expect("simulate interruption");
        assert!(recipient.list_friends().is_empty());

        let reason = recipient
            .accept_friend_invitation(preview.nonce.clone())
            .await
            .unwrap_err();
        assert!(reason.contains("MP-FRIEND-005"), "said: {reason}");
        assert!(
            recipient.list_friends().is_empty(),
            "a settled row must not invent the friendship it never wrote"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_newer_invitation_supersedes_the_stale_one_from_the_same_device() {
        let (inviter, recipient) = runtime_pair();
        let _inviter_dir = with_db(&inviter);
        let dir = with_db(&recipient);
        let older = recipient
            .preview_friend_invite(&link_from(&inviter, now()))
            .expect("preview older")
            .nonce;
        let newer = recipient
            .preview_friend_invite(&link_from(&inviter, now() + 1_000))
            .expect("preview newer")
            .nonce;
        // Only the newer link is still a decision.
        let pending = recipient.pending_friend_invites();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].nonce, newer);
        let stale = recipient.accept_friend_invitation(older).await.unwrap_err();
        assert!(stale.contains("MP-FRIEND-005"), "said: {stale}");
        let accepted = accept_over_loopback(&inviter, &recipient, newer)
            .await
            .expect("accept newer");
        assert_eq!(accepted.status, "ACCEPTED");
        assert_eq!(recipient.list_friends().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    /// A screen that mounts again shows the same signed link rather than minting
    /// a replacement, and revoking that link stops it being handed out again.
    /// The cached copy is never trusted on its own: the stored row decides.
    #[tokio::test]
    async fn a_second_mount_hands_back_the_same_invitation_until_it_is_revoked() {
        let (inviter, _recipient) = runtime_pair();
        let dir = with_db(&inviter);
        let link = link_from(&inviter, now());
        let parsed = friends::parse_invite_link(&link).expect("parse");
        let cached = SentInvite {
            nonce: parsed.nonce.clone(),
            fingerprint: identity_fingerprint(&parsed.from_public_key).expect("fingerprint"),
            link: link.clone(),
            expires_at_ms: parsed.expires_at_ms,
        };
        *inviter.inner.issued_invite.lock().expect("cache") = Some(cached);

        let again = inviter.friend_invite_signed().await.expect("reuse");
        assert_eq!(
            again.nonce, parsed.nonce,
            "a remount must not mint a new link"
        );
        assert_eq!(again.link, link);

        inviter
            .revoke_friend_invite(&parsed.nonce)
            .expect("revoke the cached link");
        let _private = crate::network::tailscale::synthetic_status_for_test(
            crate::network::tailscale::private_ready_fixture(),
        );
        let fresh = inviter
            .friend_invite_signed()
            .await
            .expect("new signed synthetic private invite");
        assert_ne!(fresh.nonce, parsed.nonce, "revoked link cannot be reused");
        std::fs::remove_dir_all(dir).ok();
    }
    #[tokio::test]
    async fn m41c_private_listener_replacement_retry_same_path_and_failure() {
        use std::{cell::Cell, net::Ipv4Addr};
        let (issuer, recipient) = runtime_pair();
        let issuer_db = with_db(&issuer);
        let recipient_db = with_db(&recipient);
        let mut observe = PrivateInterfaceObservation::default();
        let a = Ipv4Addr::new(100, 64, 0, 41);
        let mut read = crate::network::tailscale::readiness_from_status(
            crate::network::tailscale::private_ready_fixture(),
        );
        assert_eq!(observe.observe(&read), Some(a));
        let mut unavailable = read.clone();
        unavailable.state = crate::network::tailscale::TailscaleState::DaemonUnavailable;
        unavailable.ip = None;
        assert_eq!(
            observe.observe(&unavailable),
            Some(a),
            "one transient CLI failure is not confirmed outage"
        );
        assert_eq!(observe.observe(&unavailable), None);
        let b = Ipv4Addr::new(100, 64, 0, 42);
        read.ip = Some(b.to_string());
        assert_eq!(observe.observe(&read), Some(b));
        // Actual owned loopback binds, with synthetic logical private IPs.
        // No OS interface alias or actual Tailscale status/network is touched.
        let mut supervisor = FriendListenerSupervisor::default();
        let calls = Cell::new(0);
        let bind = |_ip| {
            calls.set(calls.get() + 1);
            issuer.serve_friend_exchanges_at(std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        };
        supervisor.reconcile(None, &bind).await.unwrap();
        assert_eq!(calls.get(), 0);
        let preview = recipient
            .preview_friend_invite(&link_from(&issuer, now()))
            .unwrap();
        let early = recipient
            .accept_friend_invitation(preview.nonce.clone())
            .await
            .unwrap();
        assert_eq!(early.status, "PENDING");
        supervisor.reconcile(Some(a), &bind).await.unwrap();
        let old = supervisor.server.as_ref().unwrap().1.local_addr();
        supervisor.reconcile(Some(a), &bind).await.unwrap();
        assert_eq!(calls.get(), 1, "direct/relay same private address");
        supervisor.reconcile(Some(b), &bind).await.unwrap();
        let next = supervisor.server.as_ref().unwrap().1.local_addr();
        assert_ne!(old, next);
        assert!(crate::network::friend_channel::exchange(
            old,
            "fixture stale",
            Duration::from_millis(200)
        )
        .await
        .is_err());
        supervisor
            .server
            .as_ref()
            .unwrap()
            .1
            .fail_accept_loop_for_test();
        for _ in 0..20 {
            if !supervisor.server.as_ref().unwrap().1.running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!supervisor.server.as_ref().unwrap().1.running());
        supervisor.reconcile(Some(b), &bind).await.unwrap();
        assert_eq!(calls.get(), 3);
        let current = supervisor.server.as_ref().unwrap().1.local_addr();
        {
            let mut seam = EXCHANGE_TEST_SEAM.lock().unwrap();
            seam.own_peer_key = Some("fixture-recipient.fixture-tailnet.ts.net.".into());
            seam.address = Some(current);
        }
        let result = recipient
            .retry_friend_acceptance(preview.nonce.clone())
            .await;
        {
            let mut seam = EXCHANGE_TEST_SEAM.lock().unwrap();
            seam.own_peer_key = None;
            seam.address = None;
        }
        let accepted = result.unwrap();
        assert_eq!(accepted.status, "ACCEPTED");
        assert_eq!(issuer.list_friends().len(), 1);
        assert_eq!(recipient.list_friends().len(), 1);
        assert!(recipient
            .retry_friend_acceptance(preview.nonce)
            .await
            .is_err());
        supervisor.reconcile(None, &bind).await.unwrap();
        assert!(supervisor.server.is_none());
        assert_eq!(calls.get(), 3);
        let _ = std::fs::remove_dir_all(issuer_db);
        let _ = std::fs::remove_dir_all(recipient_db);
    }
}
