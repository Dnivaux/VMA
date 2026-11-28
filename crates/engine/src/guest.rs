//! The door of a remote guest (ADR 0019 § 5): where the signalling (`vma-api`, WHIP) leaves a
//! guest's offer for `vma-io`, and gets the answer back. One door per guest input; one
//! session at a time behind it (ADR 0019, question B): a second offer is refused while the
//! first session lives, and a guest whose network dropped comes back through the same door.
//!
//! No GStreamer here: `vma-api` sees only SDP text. The door is plumbing, not state: it is
//! never in `State`, the journal or the project.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use vma_core::InputId;

use crate::state::{Change, IoRequest, Rejection, State};
use crate::{InputSpec, Secret};

/// Why an offer got no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GuestRefusal {
    /// A session already lives behind this door (or an offer waits).
    #[error("a session is already live")]
    Busy,
    /// The door is closed: its input was removed or its link revoked.
    #[error("closed")]
    Closed,
    /// No answer in time (`vma-io` busy, or the negotiation did not finish).
    #[error("no answer in time")]
    Timeout,
    /// The offer cannot be answered (not SDP, none of our codecs…).
    #[error("{0}")]
    Refused(String),
}

/// The doors of every guest input, shared by `vma-io` and the signalling.
#[derive(Debug, Clone, Default)]
pub struct GuestDoors {
    doors: Arc<Mutex<HashMap<InputId, GuestDoor>>>,
    /// The doors of the guests' return (WHEP, ADR 0019 § 4): the guest's offer to receive.
    returns: Arc<Mutex<HashMap<InputId, GuestDoor>>>,
}

impl GuestDoors {
    /// The door of `input`, opened if it was not.
    pub fn door(&self, input: InputId) -> GuestDoor {
        let mut doors = self.doors.lock().unwrap_or_else(PoisonError::into_inner);
        doors.entry(input).or_default().clone()
    }

    /// The door of `input` if it is open.
    pub fn get(&self, input: InputId) -> Option<GuestDoor> {
        let doors = self.doors.lock().unwrap_or_else(PoisonError::into_inner);
        doors.get(&input).cloned()
    }

    /// The door of `input`'s return, opened if it was not.
    pub fn return_door(&self, input: InputId) -> GuestDoor {
        let mut doors = self.returns.lock().unwrap_or_else(PoisonError::into_inner);
        doors.entry(input).or_default().clone()
    }

    /// The door of `input`'s return if it is open.
    pub fn get_return(&self, input: InputId) -> Option<GuestDoor> {
        let doors = self.returns.lock().unwrap_or_else(PoisonError::into_inner);
        doors.get(&input).cloned()
    }

    /// Closes the doors of `input` (input removed): its sessions end, a waiting offer is
    /// refused, and later offers too.
    pub fn close(&self, input: InputId) {
        for map in [&self.doors, &self.returns] {
            let door = {
                let mut doors = map.lock().unwrap_or_else(PoisonError::into_inner);
                doors.remove(&input)
            };
            if let Some(door) = door {
                door.close();
            }
        }
    }

    /// Ends the sessions of `input` (its link changed); its doors stay open.
    pub fn kick(&self, input: InputId) {
        for door in [self.get(input), self.get_return(input)]
            .into_iter()
            .flatten()
        {
            door.kick();
        }
    }
}

/// One guest's door. Cloned handles share it.
#[derive(Debug, Clone, Default)]
pub struct GuestDoor {
    inner: Arc<Mutex<Door>>,
}

#[derive(Debug, Default)]
struct Door {
    closed: bool,
    /// The offer waiting for `vma-io`.
    pending: Option<GuestOffer>,
    /// The session `vma-io` took, until it ends.
    live: Option<u64>,
    /// The guest asked to end this session (WHIP `DELETE`).
    leaving: Option<u64>,
    sessions: u64,
}

/// A guest's offer, for `vma-io`: answer it once with [`GuestReply::send`].
#[derive(Debug)]
pub struct GuestOffer {
    pub session: u64,
    pub sdp: String,
    pub reply: GuestReply,
}

/// Where the answer to an offer goes; sending it twice is impossible (it is consumed).
#[derive(Debug)]
pub struct GuestReply(Sender<Result<String, GuestRefusal>>);

impl GuestReply {
    /// The answer (SDP), or why there is none. A signalling side that gave up is ignored.
    pub fn send(self, answer: Result<String, GuestRefusal>) {
        let _ = self.0.try_send(answer);
    }
}

impl GuestDoor {
    fn lock(&self) -> std::sync::MutexGuard<'_, Door> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Signalling side: leaves the guest's offer and waits for the answer, at most `timeout`.
    /// On success, the session's number (for [`Self::leave`]) and the answer.
    pub fn offer(&self, sdp: String, timeout: Duration) -> Result<(u64, String), GuestRefusal> {
        let (session, rx): (u64, Receiver<_>) = {
            let mut door = self.lock();
            if door.closed {
                return Err(GuestRefusal::Closed);
            }
            if door.live.is_some() || door.pending.is_some() {
                return Err(GuestRefusal::Busy);
            }
            door.sessions += 1;
            let session = door.sessions;
            let (tx, rx) = crossbeam_channel::bounded(1);
            door.pending = Some(GuestOffer {
                session,
                sdp,
                reply: GuestReply(tx),
            });
            (session, rx)
        };
        match rx.recv_timeout(timeout) {
            Ok(Ok(answer)) => Ok((session, answer)),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => {
                let mut door = self.lock();
                if door.pending.as_ref().is_some_and(|o| o.session == session) {
                    door.pending = None;
                }
                // Taken but not answered in time: the session is given up too.
                if door.live == Some(session) {
                    door.leaving = Some(session);
                }
                Err(GuestRefusal::Timeout)
            }
        }
    }

    /// Signalling side: the guest ends `session` (WHIP `DELETE`). `false` if it is not the
    /// live one.
    pub fn leave(&self, session: u64) -> bool {
        let mut door = self.lock();
        let live = door.live == Some(session);
        if live {
            door.leaving = Some(session);
        }
        live
    }

    /// Whether a session lives (taken by `vma-io` and not ended).
    pub fn is_live(&self) -> bool {
        self.lock().live.is_some()
    }

    /// `vma-io`: an offer waits.
    pub fn has_offer(&self) -> bool {
        self.lock().pending.is_some()
    }

    /// `vma-io`: takes the waiting offer; its session is live from now on.
    pub fn take_offer(&self) -> Option<GuestOffer> {
        let mut door = self.lock();
        let offer = door.pending.take()?;
        door.live = Some(offer.session);
        door.leaving = None;
        Some(offer)
    }

    /// `vma-io`: whether the guest asked to end `session`, or the door was closed.
    pub fn left(&self, session: u64) -> bool {
        let door = self.lock();
        door.closed || door.leaving == Some(session)
    }

    /// `vma-io`: `session` is over (lost, left, refused); the door takes a new offer.
    pub fn ended(&self, session: u64) {
        let mut door = self.lock();
        if door.live == Some(session) {
            door.live = None;
            door.leaving = None;
        }
    }

    /// `vma-io`: ends the live session (the guest's link changed) and refuses a waiting
    /// offer; the door stays open for the next call.
    pub fn kick(&self) {
        let pending = {
            let mut door = self.lock();
            door.leaving = door.live;
            door.pending.take()
        };
        if let Some(offer) = pending {
            offer.reply.send(Err(GuestRefusal::Closed));
        }
    }

    fn close(&self) {
        let pending = {
            let mut door = self.lock();
            door.closed = true;
            door.pending.take()
        };
        if let Some(offer) = pending {
            offer.reply.send(Err(GuestRefusal::Closed));
        }
    }
}

/// Guests at most (ADR 0019 § 5, Q7).
pub const MAX_GUESTS: usize = 4;

/// A new guest link: 128 random bits, in hexadecimal (32 characters).
pub fn new_guest_token() -> Result<Secret, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    let mut token = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        // Writing into a String cannot fail.
        let _ = write!(token, "{b:02x}");
    }
    Ok(Secret::new(token))
}

/// A guest link given in a command: empty (none), redacted (read back from a journal: the
/// guest's link is gone), or 32 hexadecimal characters.
pub(crate) fn validate_guest_token(token: &Secret) -> Result<(), crate::InvalidSpec> {
    match token.expose() {
        Some(t)
            if !t.is_empty() && (t.len() != 32 || !t.bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            Err(crate::InvalidSpec::GuestToken)
        }
        _ => Ok(()),
    }
}

/// Compares in a time that does not depend on where the strings differ (a guest's link
/// is checked against every guest's).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |diff, (x, y)| diff | (x ^ y))
            == 0
}

impl State {
    /// A new guest: at most [`MAX_GUESTS`], its link (if any) not another guest's.
    pub(crate) fn check_guest(&self, spec: &InputSpec) -> Result<(), Rejection> {
        let InputSpec::Guest { token } = spec else {
            return Ok(());
        };
        let guests = self
            .inputs
            .iter()
            .filter(|i| matches!(i.spec, InputSpec::Guest { .. }))
            .count();
        if guests >= MAX_GUESTS {
            return Err(Rejection::TooManyGuests);
        }
        self.check_token_free(token, None)
    }

    fn check_token_free(&self, token: &Secret, except: Option<InputId>) -> Result<(), Rejection> {
        match token.expose() {
            Some(t)
                if !t.is_empty() && self.guest_by_token(t).is_some_and(|g| Some(g) != except) =>
            {
                Err(Rejection::InvalidInput(crate::InvalidSpec::GuestToken))
            }
            _ => Ok(()),
        }
    }

    /// `Command::SetGuestLink`.
    pub(crate) fn set_guest_link(
        &mut self,
        input: InputId,
        token: &Secret,
    ) -> Result<Change, Rejection> {
        self.require(input)?;
        if !matches!(
            self.input(input).map(|i| &i.spec),
            Some(InputSpec::Guest { .. })
        ) {
            return Err(Rejection::NotGuest(input));
        }
        validate_guest_token(token).map_err(Rejection::InvalidInput)?;
        self.check_token_free(token, Some(input))?;
        if let Some(InputSpec::Guest { token: current }) = self
            .inputs
            .iter_mut()
            .find(|i| i.id == input)
            .map(|i| &mut i.spec)
        {
            *current = token.clone();
        }
        Ok(Change {
            changed: true,
            io: vec![IoRequest::GuestKick { input }],
        })
    }

    /// The guest whose link is `token` (none for an empty or redacted link).
    pub fn guest_by_token(&self, token: &str) -> Option<InputId> {
        if token.is_empty() {
            return None;
        }
        let mut found = None;
        for input in &self.inputs {
            if let InputSpec::Guest { token: t } = &input.spec
                && let Some(t) = t.expose()
                && same(t, token)
            {
                found = Some(input.id);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(5);

    /// `vma-io`'s side in a thread: takes the offer and answers it.
    fn answer_in_thread(
        door: &GuestDoor,
        answer: Result<String, GuestRefusal>,
    ) -> std::thread::JoinHandle<u64> {
        let door = door.clone();
        std::thread::spawn(move || {
            loop {
                if let Some(offer) = door.take_offer() {
                    offer.reply.send(answer);
                    return offer.session;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    }

    #[test]
    fn one_session_at_a_time_then_a_new_one() {
        let door = GuestDoor::default();
        let io = answer_in_thread(&door, Ok("answer".into()));
        let (session, answer) = door.offer("offer".into(), LONG).unwrap();
        assert_eq!(answer, "answer");
        assert_eq!(io.join().unwrap(), session);
        assert!(door.is_live());
        assert_eq!(door.offer("again".into(), LONG), Err(GuestRefusal::Busy));

        // The guest leaves: vma-io sees it, ends the session; the door takes a new offer.
        assert!(!door.leave(session + 1), "not the live one");
        assert!(door.leave(session));
        assert!(door.left(session));
        door.ended(session);
        assert!(!door.is_live());
        let io = answer_in_thread(&door, Ok("second".into()));
        let (second, answer) = door.offer("offer".into(), LONG).unwrap();
        assert_eq!((second, answer.as_str()), (session + 1, "second"));
        io.join().unwrap();
        assert!(!door.left(second), "a new session starts unleft");
    }

    #[test]
    fn a_refused_offer_and_one_never_taken() {
        let door = GuestDoor::default();
        let io = answer_in_thread(&door, Err(GuestRefusal::Refused("no codec".into())));
        assert_eq!(
            door.offer("offer".into(), LONG),
            Err(GuestRefusal::Refused("no codec".into()))
        );
        let session = io.join().unwrap();
        door.ended(session);

        assert_eq!(
            door.offer("offer".into(), Duration::from_millis(20)),
            Err(GuestRefusal::Timeout)
        );
        assert!(!door.has_offer(), "an offer given up is withdrawn");
    }

    #[test]
    fn closing_refuses_the_waiting_offer_and_ends_the_session() {
        let doors = GuestDoors::default();
        let input = InputId(1);
        let door = doors.door(input);
        let io = answer_in_thread(&door, Ok("answer".into()));
        let (session, _) = door.offer("offer".into(), LONG).unwrap();
        io.join().unwrap();

        let waiting = {
            let door = door.clone();
            std::thread::spawn(move || door.offer("offer".into(), LONG))
        };
        doors.close(input);
        assert!(door.left(session), "the live session is told to end");
        assert!(matches!(
            waiting.join().unwrap(),
            Err(GuestRefusal::Busy | GuestRefusal::Closed)
        ));
        assert_eq!(door.offer("offer".into(), LONG), Err(GuestRefusal::Closed));
        assert!(doors.get(input).is_none());
    }

    fn guest(s: &mut State) -> InputId {
        s.apply(&crate::Command::AddInput {
            spec: InputSpec::Guest {
                token: new_guest_token().unwrap(),
            },
            name: None,
        })
        .unwrap();
        s.inputs.last().unwrap().id
    }

    fn token_of(s: &State, input: InputId) -> String {
        match &s.input(input).unwrap().spec {
            InputSpec::Guest { token } => token.expose().unwrap().to_owned(),
            other => panic!("{other:?}"),
        }
    }

    fn state() -> State {
        State::new(crate::Format {
            rate: vma_core::FrameRate::FPS_50,
            resolution: vma_core::Resolution::HD_1080,
        })
    }

    #[test]
    fn a_new_link_is_128_random_bits_in_hexadecimal() {
        let a = new_guest_token().unwrap();
        let b = new_guest_token().unwrap();
        let a = a.expose().unwrap();
        assert_eq!(a.len(), 32);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(Some(a), b.expose());
    }

    /// G8: at most four guests, each with its own link, found by it (and by nothing else).
    #[test]
    fn four_guests_each_found_by_its_own_link() {
        let mut s = state();
        let guests: Vec<_> = (0..MAX_GUESTS).map(|_| guest(&mut s)).collect();
        for &g in &guests {
            assert_eq!(s.guest_by_token(&token_of(&s, g)), Some(g));
        }
        assert_eq!(s.guest_by_token(""), None);
        assert_eq!(s.guest_by_token(&"0".repeat(32)), None);
        let fifth = s.apply(&crate::Command::AddInput {
            spec: InputSpec::Guest {
                token: new_guest_token().unwrap(),
            },
            name: None,
        });
        assert_eq!(fifth, Err(Rejection::TooManyGuests));

        let mut other = state();
        let taken = Secret::new(token_of(&s, guests[0]));
        other
            .apply(&crate::Command::AddInput {
                spec: InputSpec::Guest {
                    token: taken.clone(),
                },
                name: None,
            })
            .unwrap();
        assert_eq!(
            other.apply(&crate::Command::AddInput {
                spec: InputSpec::Guest { token: taken },
                name: None,
            }),
            Err(Rejection::InvalidInput(crate::InvalidSpec::GuestToken)),
            "a link is one guest's"
        );
        for bad in ["short", &"g".repeat(32)] {
            assert_eq!(
                other.apply(&crate::Command::AddInput {
                    spec: InputSpec::Guest {
                        token: Secret::new(bad)
                    },
                    name: None,
                }),
                Err(Rejection::InvalidInput(crate::InvalidSpec::GuestToken))
            );
        }
    }

    /// G8: a new link, or none, ends the session at once and the old link finds no one.
    #[test]
    fn a_new_link_or_none_revokes_the_old_one_at_once() {
        let mut s = state();
        let g = guest(&mut s);
        let old = token_of(&s, g);
        let new = new_guest_token().unwrap();
        let io = s
            .apply(&crate::Command::SetGuestLink {
                input: g,
                token: new.clone(),
            })
            .unwrap();
        assert_eq!(io, [IoRequest::GuestKick { input: g }]);
        assert_eq!(s.guest_by_token(&old), None);
        assert_eq!(s.guest_by_token(new.expose().unwrap()), Some(g));

        let io = s
            .apply(&crate::Command::SetGuestLink {
                input: g,
                token: Secret::none(),
            })
            .unwrap();
        assert_eq!(io, [IoRequest::GuestKick { input: g }]);
        assert_eq!(s.guest_by_token(new.expose().unwrap()), None, "revoked");

        let color = {
            s.apply(&crate::Command::AddInput {
                spec: InputSpec::Color {
                    color: vma_core::Rgb8::new(0, 0, 0),
                },
                name: None,
            })
            .unwrap();
            s.inputs.last().unwrap().id
        };
        assert_eq!(
            s.apply(&crate::Command::SetGuestLink {
                input: color,
                token: Secret::none()
            }),
            Err(Rejection::NotGuest(color))
        );
    }

    /// G8: a link is never written in clear (journal lines, state, debug output).
    #[test]
    fn a_link_is_never_written_in_clear() {
        let token = new_guest_token().unwrap();
        let value = token.expose().unwrap().to_owned();
        let command = crate::Command::AddInput {
            spec: InputSpec::Guest {
                token: token.clone(),
            },
            name: None,
        };
        let json = serde_json::to_string(&command).unwrap();
        assert!(!json.contains(&value), "{json}");
        assert!(!format!("{command:?}").contains(&value));
        let mut s = state();
        s.apply(&command).unwrap();
        let state = serde_json::to_string(&s).unwrap();
        assert!(!state.contains(&value));
        // Read back from a journal: the link is gone, the guest stays without one.
        let back: crate::Command = serde_json::from_str(&json).unwrap();
        assert_eq!(state_from(&back).guest_by_token(&value), None);
    }

    fn state_from(command: &crate::Command) -> State {
        let mut s = state();
        s.apply(command).unwrap();
        s
    }

    #[test]
    fn a_kick_ends_the_session_and_refuses_a_waiting_offer() {
        let door = GuestDoor::default();
        let io = answer_in_thread(&door, Ok("answer".into()));
        let (session, _) = door.offer("offer".into(), LONG).unwrap();
        io.join().unwrap();
        door.kick();
        assert!(door.left(session));
        door.ended(session);
        assert!(!door.left(session + 1), "the door stays open");
    }
}
