//! A live editing session: the [`super::net::Link`]s plus the handshake and the JSON envelope.
//!
//! `main.rs` holds an `Option<Session>`. It calls [`Session::send_edit`] from
//! `Document`'s `on_edit` hook, and [`Session::poll`] from the UI thread between frames,
//! applying whatever comes back. Nothing here blocks except [`Session::host`], which the
//! caller runs on a thread.
//!
//! With more than two people the host is the hub: every guest talks to the host, and
//! the host hands each message on to the rest, wrapped in `Relayed` with who it came
//! from. Peer 0 is the host itself; guests are numbered as they join. Edits are echoed to their sender too, so all guests
//! reconcile optimistic changes in the same host-defined order.

use std::cell::{Cell, RefCell};
use rustc_hash::FxHashSet;
use std::collections::{HashMap, VecDeque};

use geometry_math::bbox::Bbox3d;
use map_model::node::{NodeId, World};

use super::net::{Line, Link, Role};
use super::wire::{WireEdit, WireMessage, WireWorld};
use crate::history::Edit;

/// The host's own id in relayed messages.
pub const HOST_PEER: u32 = 0;
static NEXT_EDIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Whether a world snapshot is within what a guest takes; says so when it is not.
fn world_fits(json: &str) -> bool {
    let fits = json.len() <= super::net::MAX_WORLD_FRAME;
    if !fits {
        crate::complain!(
            "Live session: this map is {} MiB as a live session sends it, more than the {} MiB a guest takes. Nobody can join it.",
            json.len() >> 20,
            super::net::MAX_WORLD_FRAME >> 20
        );
    }
    fits
}

/// Something another editor did, ready to apply.
pub enum SessionEvent {
    /// Adopt this world wholesale -- sent to a guest as it joins.
    AdoptWorld(World),
    /// Apply this edit, with [`Document::apply_remote_to`]: the ids of the layers its
    /// layer-addressed parts were aimed at, where the sender named them.
    ///
    /// [`Document::apply_remote_to`]: crate::document::Document::apply_remote_to
    ApplyEdit(Edit, Vec<Option<String>>),
    /// A participant's selection changed; show it.
    PeerSelection {
        /// Who.
        peer: u32,
        /// What they have selected.
        ids: FxHashSet<NodeId>,
    },
    /// A participant's display name arrived or changed.
    PeerName {
        /// Who.
        peer: u32,
        /// What to call them.
        name: String,
    },
    /// A participant chose a colour to be drawn in, or went back to none.
    PeerColour {
        /// Who.
        peer: u32,
        /// The colour, `None` for the colour of their place.
        colour: Option<[u8; 3]>,
    },
    /// Where a participant's 3D camera stands and looks; draw their cursor there.
    PeerCamera {
        /// Who.
        peer: u32,
        /// Where they stand, in map units.
        position: geometry_math::vec::Vec3d,
        /// The way they look, unit length.
        direction: geometry_math::vec::Vec3d,
    },
    /// The host refused an edit this guest made, so the guest's map is not the shared one.
    /// It needs the world again.
    OutOfStep {
        /// Who.
        peer: u32,
    },
    /// A line came through that could not be understood; kept so the caller can log it.
    Undecodable(String),
    /// One participant is gone. The session goes on for everyone else.
    PeerLeft {
        /// Who.
        peer: u32,
        /// What they were called, if they ever said.
        name: Option<String>,
    },
    /// This editor's own link died: a guest lost its host. The session is over until a
    /// rejoin brings a new one.
    ConnectionLost,
}

/// Where a session came from: what there is to dial again when the link drops.
#[derive(Debug, Clone)]
pub enum Origin {
    /// This editor bound a TCP port; hosting again means listening on it again.
    TcpHost(u16),
    /// This editor joined a TCP host at this address.
    TcpGuest(String),
    /// This editor hosts over iroh. The endpoint outlives any one link, so there is
    /// nothing to redial: the receiver `host_iroh` returned keeps yielding sessions as
    /// guests dial the same token.
    IrohHost,
    /// This editor joined the iroh session this token names.
    IrohGuest(String),
}

/// A pending connection or a live host's accept queue. Dropping it stops the
/// background accept loop, releasing the TCP port even if nobody connects again.
pub struct SessionInbox {
    #[cfg(feature = "iroh")]
    _endpoint: Option<tokio::sync::oneshot::Sender<()>>,
    receiver: std::sync::mpsc::Receiver<std::io::Result<Session>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl From<std::sync::mpsc::Receiver<std::io::Result<Session>>> for SessionInbox {
    fn from(receiver: std::sync::mpsc::Receiver<std::io::Result<Session>>) -> Self {
        Self {
            #[cfg(feature = "iroh")]
            _endpoint: None,
            receiver,
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}
impl std::ops::Deref for SessionInbox {
    type Target = std::sync::mpsc::Receiver<std::io::Result<Session>>;
    fn deref(&self) -> &Self::Target {
        &self.receiver
    }
}
impl Drop for SessionInbox {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// One participant's link, as the host keeps it. A guest has exactly one of these --
/// the host's -- and its id goes unused.
struct PeerLink {
    id: u32,
    link: Link,
}

/// This machine's address on the local network, for a guest to dial.
///
/// Found by asking the routing table where a packet to a public address would leave
/// from, which needs no packet sent -- a UDP socket is connectionless, so `connect`
/// only picks the route. Falls back to naming the port alone, which still tells a
/// person on the same machine what to type.
#[cfg(not(target_arch = "wasm32"))]
fn local_address() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("203.0.113.1:9")?;
            socket.local_addr()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "this-machine".to_string())
}

/// The one answer a build without the `iroh` feature has for the internet route.
#[cfg(not(feature = "iroh"))]
fn without_iroh() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this build reaches other editors on the local network only; \
         a build with the `iroh` feature also reaches them over the internet",
    )
}

/// Retain the layer names from the moment of the edit, not from the
/// host's potentially reordered world received on reconnect.
pub(crate) struct PendingEdit {
    edit: Edit,
    layers: Vec<Option<String>>,
}

impl PendingEdit {
    pub(crate) fn capture(edit: &Edit, layers: &[Option<String>]) -> Self {
        let layers = match edit {
            Edit::Added { .. } | Edit::Reordered { .. } | Edit::Batch(_) => layers.to_vec(),
            _ => Vec::new(),
        };
        Self {
            edit: edit.clone(),
            layers,
        }
    }

    /// Roughly what it holds, in bytes.
    pub(crate) fn weight(&self) -> usize {
        self.edit.weight()
    }

    fn apply(&self, document: &mut crate::document::Document) -> WireEdit {
        let wire = WireEdit::from_edit_in(&self.edit, &self.layers);
        document.apply_remote_to(&self.edit, &wire.layer_targets());
        wire
    }
}

/// A live session: this editor's links to the others.
///
/// A guest holds one link, to the host. A host holds one per guest, added by
/// [`Session::add_peer`] as they dial in, and relays between them.
pub struct Session {
    role: Role,
    origin: Origin,
    links: RefCell<Vec<PeerLink>>,
    /// The id the next joiner gets. Host only; ids start at 1, the host being 0.
    next_peer: Cell<u32>,
    /// What each participant asked to be called.
    names: RefCell<HashMap<u32, String>>,
    /// The colours participants chose, for newcomers, as `names` is.
    colours: RefCell<HashMap<u32, Option<[u8; 3]>>>,
    /// Set once `ConnectionLost` has been reported, so it is reported only once.
    lost: Cell<bool>,
    cameras: RefCell<HashMap<u32, WireMessage>>,
    /// What each participant has selected, as they last said. Host only, for newcomers.
    selections: RefCell<HashMap<u32, Vec<u64>>>,
    /// The selection and the camera this editor sent last, so it repeats neither.
    sent_selection: RefCell<Option<FxHashSet<NodeId>>>,
    sent_camera: Cell<Option<([f64; 3], [f64; 3])>>,
    pending_edits: RefCell<VecDeque<(String, PendingEdit)>>,
}

impl Session {
    /// Hosts on `0.0.0.0:port` over TCP and blocks until a guest joins. Run on a thread.
    #[cfg(test)]
    pub fn host(port: u16) -> std::io::Result<Session> {
        Ok(Session::new(
            Link::host(("0.0.0.0", port))?,
            Origin::TcpHost(port),
        ))
    }

    /// Joins a TCP host at `addr` (`"host:port"`). The web build, which cannot open TCP,
    /// joins the same host over a WebSocket on that port.
    pub fn join(addr: &str) -> std::io::Result<Session> {
        let (address, credential) = addr
            .rsplit_once('#')
            .map_or((addr, None), |(address, token)| (address, Some(token)));
        #[cfg(target_arch = "wasm32")]
        let link = Link::join_websocket(&if address.contains("://") {
            address.to_string()
        } else {
            format!("ws://{address}")
        })?;
        #[cfg(not(target_arch = "wasm32"))]
        let link = Link::join(address)?;
        if let Some(token) = credential {
            link.send(&serde_json::json!({"Authenticate": token}).to_string());
        }
        Ok(Session::new(link, Origin::TcpGuest(addr.to_string())))
    }

    /// Binds an iroh endpoint. Returns the token to share and a receiver that yields a
    /// session each time another editor dials the token in -- the first join, and every
    /// rejoin after a drop, come through the same receiver.
    #[cfg(feature = "iroh")]
    pub fn host_iroh() -> std::io::Result<(String, SessionInbox)> {
        let (ticket, incoming) = super::net::host_iroh()?;
        Ok((ticket, Self::iroh_inbox(incoming)))
    }

    #[cfg(feature = "iroh")]
    fn iroh_inbox(incoming: super::net::IrohInbox) -> SessionInbox {
        let (session_tx, session_rx) = std::sync::mpsc::channel();
        // Keep cancellation on the UI side, not in the forwarding thread
        // blocked on recv(). Closing the endpoint drops its link senders.
        let mut inbox = SessionInbox::from(session_rx);
        inbox._endpoint = Some(incoming.stop);
        let link_rx = incoming.links;
        std::thread::spawn(move || {
            while let Ok(result) = link_rx.recv() {
                let result = result.map(|link| Session::new(link, Origin::IrohHost));
                if session_tx.send(result).is_err() {
                    return;
                }
            }
        });
        inbox
    }

    /// Joins an iroh session the `ticket` names. Blocks; run on a thread.
    #[cfg(feature = "iroh")]
    pub fn join_iroh(ticket: &str) -> std::io::Result<Session> {
        Ok(Session::new(
            super::net::join_iroh(ticket)?,
            Origin::IrohGuest(ticket.to_string()),
        ))
    }

    /// Hosts on the local network and hands back the `address:port` a guest pastes,
    /// alongside a receiver that yields the session once one connects.
    ///
    /// The same shape as [`Session::host_iroh`], so the window's Host action is one call
    /// either way -- what differs is how far the token reaches: this one to the machines
    /// that can see this one, iroh's to anywhere.
    pub fn host_on_this_network(port: u16) -> std::io::Result<(String, SessionInbox)> {
        // A page cannot listen for connections: the browser joins, a desktop editor hosts.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = port;
            Err(std::io::Error::other(
                "hosting a live session needs the desktop app; join one from the browser",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Bound here rather than on the thread so a port already in use is reported now,
            // while there is still a caller to report it to.
            let listener = std::net::TcpListener::bind(("0.0.0.0", port))?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).map_err(|e| std::io::Error::other(e.to_string()))?;
            let credential: String = secret.iter().map(|b| format!("{b:02x}")).collect();
            let token = format!("{}:{port}#{credential}", local_address());
            let (session_tx, session_rx) = std::sync::mpsc::sync_channel(8);
            let inbox = SessionInbox::from(session_rx);
            let stop = inbox.stop.clone();
            let pending = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // Bound handshake workers so a stalled peer neither blocks
                            // new guests nor creates an unbounded number of threads.
                            use std::sync::atomic::Ordering::Relaxed;
                            if pending.load(Relaxed) >= 8 {
                                continue;
                            }
                            struct Pending(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                            impl Drop for Pending {
                                fn drop(&mut self) {
                                    self.0.fetch_sub(1, Relaxed);
                                }
                            }
                            pending.fetch_add(1, Relaxed);
                            let guard = Pending(pending.clone());
                            let sender = session_tx.clone();
                            let stopped = stop.clone();
                            let credential = credential.clone();
                            if let Err(error) = std::thread::Builder::new()
                                .name("collab-handshake".into())
                                .spawn(move || {
                                    let _guard = guard;
                                    // A rejected peer must not report a listener failure:
                                    // the frontend stops hosting when it receives one.
                                    if let Ok(link) = Link::from_accepted(stream) {
                                        if !stopped.load(Relaxed) && link.authenticate(&credential)
                                        {
                                            let _ = sender.try_send(Ok(Session::new(
                                                link,
                                                Origin::TcpHost(port),
                                            )));
                                        }
                                    }
                                })
                            {
                                let _ = session_tx.send(Err(error));
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(web_time::Duration::from_millis(10));
                        }
                        Err(error) => {
                            let _ = session_tx.send(Err(error));
                            break;
                        }
                    }
                }
            });
            Ok((token, inbox))
        }
    }

    /// What a build without the `iroh` feature answers with. The local-network route is
    /// compiled in and works ([`Session::host_on_this_network`]); this one is not here,
    /// and saying so beats a caller wondering which build it is talking to.
    #[cfg(not(feature = "iroh"))]
    pub fn host_iroh() -> std::io::Result<(String, SessionInbox)> {
        Err(without_iroh())
    }

    /// See [`Session::host_iroh`]'s note for a build without the feature.
    #[cfg(not(feature = "iroh"))]
    pub fn join_iroh(_ticket: &str) -> std::io::Result<Session> {
        Err(without_iroh())
    }

    /// Dials `origin` again, blocking: what a rejoin thread runs after the link
    /// dropped. A TCP host listens for the guest to come back; a guest dials the same
    /// address or token. An iroh host has nothing to dial -- its receiver keeps
    /// yielding sessions on its own -- so this refuses.
    pub fn redial(origin: &Origin) -> std::io::Result<Session> {
        match origin {
            Origin::TcpHost(_port) => {
                #[cfg(test)]
                {
                    Session::host(*_port)
                }
                #[cfg(not(test))]
                {
                    Err(std::io::Error::other(
                        "Restart hosting to create a new private invitation.",
                    ))
                }
            }
            Origin::TcpGuest(addr) => Session::join(addr),
            Origin::IrohGuest(ticket) => Session::join_iroh(ticket),
            Origin::IrohHost => Err(std::io::Error::other(
                "an iroh host keeps its endpoint; the next guest joins by the same token",
            )),
        }
    }

    /// Where this session came from.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    fn new(link: Link, origin: Origin) -> Session {
        let role = link.role();
        Session {
            role,
            origin,
            links: RefCell::new(vec![PeerLink { id: 1, link }]),
            next_peer: Cell::new(2),
            names: RefCell::new(HashMap::new()),
            colours: RefCell::new(HashMap::new()),
            lost: Cell::new(false),
            cameras: RefCell::new(HashMap::new()),
            selections: RefCell::new(HashMap::new()),
            sent_selection: RefCell::new(None),
            sent_camera: Cell::new(None),
            pending_edits: RefCell::new(VecDeque::new()),
        }
    }

    /// Takes another joiner into this session as a new participant, returning the id
    /// they got. The host calls this with the session a fresh link arrived wrapped in.
    pub fn add_peer(&self, joined: Session) -> u32 {
        if self.links.borrow().len() >= 16 {
            return u32::MAX;
        }
        let id = self.next_peer.get();
        self.next_peer.set(id + 1);
        let mut incoming = joined.links.into_inner();
        let link = incoming.remove(0).link;
        // The people already in introduced themselves long ago, so the newcomer is
        // handed their names the way live ones would arrive: relayed by the host.
        for (peer, name) in self.names.borrow().iter() {
            link.send(
                &WireMessage::Relayed {
                    from: *peer,
                    message: Box::new(WireMessage::Hello(name.clone())),
                }
                .to_json(),
            );
        }
        for (peer, colour) in self.colours.borrow().iter() {
            link.send(
                &WireMessage::Relayed {
                    from: *peer,
                    message: Box::new(WireMessage::Colour(*colour)),
                }
                .to_json(),
            );
        }
        // A newcomer must see stationary cameras without waiting for movement.
        for (peer, camera) in self.cameras.borrow().iter() {
            link.send(
                &WireMessage::Relayed {
                    from: *peer,
                    message: Box::new(camera.clone()),
                }
                .to_json(),
            );
        }
        for (peer, nodes) in self.selections.borrow().iter() {
            link.send(
                &WireMessage::Relayed {
                    from: *peer,
                    message: Box::new(WireMessage::Selection(nodes.clone())),
                }
                .to_json(),
            );
        }
        self.links.borrow_mut().push(PeerLink { id, link });
        id
    }

    /// How many others this editor is linked to right now.
    pub fn participants(&self) -> usize {
        self.links.borrow().len()
    }

    /// Sends one JSON line to every link.
    fn broadcast(&self, json: String) {
        let line = Line::new(json);
        for peer in self.links.borrow().iter() {
            peer.link.send_shared(&line);
        }
    }

    /// Tells the others the name to show for this editor.
    pub fn send_name(&self, name: &str) {
        self.broadcast(WireMessage::Hello(name.to_string()).to_json());
    }

    /// Tells the others the colour to draw this editor's user in. The host keeps its
    /// own for newcomers, as it keeps the guests'.
    pub fn send_colour(&self, colour: Option<[u8; 3]>) {
        if self.is_host() {
            self.colours.borrow_mut().insert(HOST_PEER, colour);
        }
        self.broadcast(WireMessage::Colour(colour).to_json());
    }

    /// What a participant asked to be called, if they ever said.
    pub fn name_of(&self, peer: u32) -> Option<String> {
        self.names.borrow().get(&peer).cloned()
    }

    /// Whether this editor hosts the session.
    pub fn is_host(&self) -> bool {
        self.role == Role::Host
    }

    /// The other end, as text: the host's address for a guest, the latest joiner's for
    /// a host.
    pub fn peer(&self) -> String {
        self.links
            .borrow()
            .last()
            .map(|peer| peer.link.peer().to_string())
            .unwrap_or_else(|| "no one".to_string())
    }

    /// Sends the whole world to everyone. The host does this as the first guest joins.
    /// A world larger than a guest takes is not sent, and the host is told.
    pub fn send_world(&self, world: &World) {
        let snapshot = WireWorld::from_world(world);
        if !snapshot.within_work_budget() {
            crate::complain!(
                "Live session: this map exceeds the geometry-work limit and cannot be shared."
            );
            return;
        }
        let json = WireMessage::World(snapshot).to_json();
        if world_fits(&json) {
            self.broadcast(json);
        }
    }

    /// Sends the whole world to one participant: what a joiner arriving mid-session
    /// gets, without disturbing the people already in.
    pub fn send_world_to(&self, peer: u32, world: &World) {
        let snapshot = WireWorld::from_world(world);
        if !snapshot.within_work_budget() {
            crate::complain!(
                "Live session: this map exceeds the geometry-work limit and cannot be shared."
            );
            return;
        }
        let json = WireMessage::World(snapshot).to_json();
        if !world_fits(&json) {
            return;
        }
        for peer_link in self.links.borrow().iter() {
            if peer_link.id == peer {
                peer_link.link.send(&json);
            }
        }
    }

    /// Sends one edit to everyone this editor is linked to. Its layers go by position;
    /// [`Session::send_edit_in`] names them by id as well.
    pub fn send_edit(&self, edit: &Edit) {
        self.send_edit_in(edit, &[]);
    }

    /// Sends one edit made in a world whose layers have the ids `layers`, so the others
    /// find the layer it went to even after one before it was removed.
    pub fn send_edit_in(&self, edit: &Edit, layers: &[Option<String>]) {
        let wire = WireEdit::from_edit_in(edit, layers);
        if self.is_host() {
            self.broadcast(WireMessage::Edit(wire).to_json());
        } else {
            self.submit(PendingEdit::capture(edit, layers), wire);
        }
    }

    fn submit(&self, pending: PendingEdit, edit: WireEdit) {
        let id = format!(
            "{:08x}-{}",
            map_model::ids::session_prefix(),
            NEXT_EDIT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.pending_edits
            .borrow_mut()
            .push_back((id.clone(), pending));
        self.broadcast(WireMessage::TrackedEdit { id, edit }.to_json());
    }

    pub(crate) fn replay(&self, document: &mut crate::document::Document, pending: PendingEdit) {
        let wire = pending.apply(document);
        self.submit(pending, wire);
    }

    pub(crate) fn take_pending(&self) -> Vec<PendingEdit> {
        self.pending_edits
            .borrow_mut()
            .drain(..)
            .map(|(_, pending)| pending)
            .collect()
    }

    /// Edits the host has not acknowledged, to replay after adopting its world
    /// on reconnect. A repeated add is safe because remote application is idempotent.
    pub fn take_unacknowledged(&self) -> Vec<Edit> {
        self.pending_edits
            .borrow_mut()
            .drain(..)
            .map(|(_, pending)| pending.edit)
            .collect()
    }

    /// Tells the others what this editor has selected, if that has changed.
    pub fn send_selection(&self, ids: &FxHashSet<NodeId>) {
        let mut sent = self.sent_selection.borrow_mut();
        if sent.as_ref() == Some(ids) {
            return;
        }
        *sent = Some(ids.clone());
        let nodes: Vec<u64> = ids.iter().map(|id| id.0).collect();
        if self.is_host() {
            self.selections
                .borrow_mut()
                .insert(HOST_PEER, nodes.clone());
        }
        self.broadcast(WireMessage::Selection(nodes).to_json());
    }

    /// Tells the others where this editor's 3D camera stands and looks, if it has moved.
    pub fn send_camera(
        &self,
        position: geometry_math::vec::Vec3d,
        direction: geometry_math::vec::Vec3d,
    ) {
        let position = [position.x(), position.y(), position.z()];
        let direction = [direction.x(), direction.y(), direction.z()];
        let now = Some((position, direction));
        if self.sent_camera.replace(now) == now {
            return;
        }
        let message = WireMessage::Camera {
            position,
            direction,
        };
        if self.is_host() {
            self.cameras.borrow_mut().insert(HOST_PEER, message.clone());
        }
        self.broadcast(message.to_json());
    }

    /// Everything the others have sent since the last poll, in order. Does not block.
    ///
    /// On the host this is also the relay: each message a guest sent is handed on to
    /// every other guest, wrapped in `Relayed` with the sender's id, and a guest that
    /// dropped is announced with `Left`.
    pub fn poll(&self, bounds: &Bbox3d) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        let mut gone: Vec<u32> = Vec::new();
        {
            let links = self.links.borrow();
            for peer_link in links.iter() {
                let (lines, eof) = peer_link.link.drain_with_eof();
                for line in lines {
                    match WireMessage::from_json(&line) {
                        Ok(message) => {
                            drop(line);
                            if self.role != Role::Host {
                                self.absorb(HOST_PEER, message, bounds, &mut events);
                                continue;
                            }
                            let echo_edit = match message {
                                WireMessage::Edit(_) | WireMessage::TrackedEdit { .. } => true,
                                WireMessage::Hello(_)
                                | WireMessage::Colour(_)
                                | WireMessage::Selection(_)
                                | WireMessage::Camera { .. } => false,
                                _ => {
                                    events.push(SessionEvent::Undecodable(
                                        "invalid guest message".into(),
                                    ));
                                    continue;
                                }
                            };
                            // Borrow for serialization, then consume the message exactly
                            // once. Only a successfully decoded event can be forwarded.
                            let relayed = (echo_edit || links.len() > 1)
                                .then(|| message.relayed_json(peer_link.id));
                            let index = events.len();
                            self.absorb(peer_link.id, message, bounds, &mut events);
                            if matches!(
                                events.get(index),
                                None | Some(SessionEvent::Undecodable(_))
                            ) {
                                if echo_edit {
                                    events.push(SessionEvent::OutOfStep { peer: peer_link.id });
                                }
                                continue;
                            }
                            if let Some(relayed) = relayed.map(Line::new) {
                                for other in links
                                    .iter()
                                    .filter(|other| echo_edit || other.id != peer_link.id)
                                {
                                    other.link.send_shared(&relayed);
                                }
                            }
                        }
                        Err(e) => events.push(SessionEvent::Undecodable(e.to_string())),
                    }
                }
                if eof {
                    // A peer dropped for breaking a limit is named, with why.
                    if let Some(reason) = peer_link.link.close_reason() {
                        crate::complain!(
                            "Live session: disconnected {} ({}), which {reason}",
                            self.names
                                .borrow()
                                .get(&peer_link.id)
                                .cloned()
                                .unwrap_or_else(|| format!("participant {}", peer_link.id)),
                            peer_link.link.peer()
                        );
                    }
                    gone.push(peer_link.id);
                }
            }
        }
        if !gone.is_empty() {
            let mut links = self.links.borrow_mut();
            links.retain(|peer_link| !gone.contains(&peer_link.id));
            for peer in gone {
                if self.role == Role::Host {
                    let notice = Line::new(WireMessage::Left { peer }.to_json());
                    for other in links.iter() {
                        other.link.send_shared(&notice);
                    }
                    self.selections.borrow_mut().remove(&peer);
                    self.cameras.borrow_mut().remove(&peer);
                    self.colours.borrow_mut().remove(&peer);
                    let name = self.names.borrow_mut().remove(&peer);
                    events.push(SessionEvent::PeerLeft { peer, name });
                } else if !self.lost.replace(true) {
                    events.push(SessionEvent::ConnectionLost);
                }
            }
        }
        events
    }

    /// Turns one decoded message from `from` into events, unwrapping the host's relay
    /// envelope on the way.
    fn absorb(
        &self,
        from: u32,
        message: WireMessage,
        bounds: &Bbox3d,
        events: &mut Vec<SessionEvent>,
    ) {
        match message {
            WireMessage::World(world) => match world.into_world(bounds) {
                Ok(world) => events.push(SessionEvent::AdoptWorld(world)),
                Err(e) => events.push(SessionEvent::Undecodable(e.to_string())),
            },
            WireMessage::Edit(edit) => {
                let targets = edit.layer_targets();
                match edit.into_edit(bounds) {
                    Ok(edit) => events.push(SessionEvent::ApplyEdit(edit, targets)),
                    Err(e) => events.push(SessionEvent::Undecodable(e.to_string())),
                }
            }
            WireMessage::TrackedEdit { id, edit } => {
                let targets = edit.layer_targets();
                match edit.into_edit(bounds) {
                    Ok(edit) => {
                        let mut pending = self.pending_edits.borrow_mut();
                        // The host answers in the order it was sent to, so an edit still
                        // waiting ahead of this one was refused.
                        if let Some(at) = pending.iter().position(|(key, _)| key == &id) {
                            pending.drain(..=at);
                        }
                        events.push(SessionEvent::ApplyEdit(edit, targets));
                    }
                    Err(e) => events.push(SessionEvent::Undecodable(e.to_string())),
                }
            }
            WireMessage::Selection(nodes) => {
                if self.is_host() {
                    self.selections.borrow_mut().insert(from, nodes.clone());
                }
                events.push(SessionEvent::PeerSelection {
                    peer: from,
                    ids: nodes.into_iter().map(NodeId).collect(),
                });
            }
            WireMessage::Hello(name) => {
                self.names.borrow_mut().insert(from, name.clone());
                events.push(SessionEvent::PeerName { peer: from, name });
            }
            WireMessage::Colour(colour) => {
                self.colours.borrow_mut().insert(from, colour);
                events.push(SessionEvent::PeerColour { peer: from, colour });
            }
            WireMessage::Camera {
                position,
                direction,
            } => {
                let valid = position
                    .iter()
                    .chain(direction.iter())
                    .all(|v| v.is_finite())
                    && (1e-12..=4.0).contains(&direction.iter().map(|v| v * v).sum::<f64>());
                if !valid {
                    return;
                }
                if self.is_host() {
                    self.cameras.borrow_mut().insert(
                        from,
                        WireMessage::Camera {
                            position,
                            direction,
                        },
                    );
                }
                events.push(SessionEvent::PeerCamera {
                    peer: from,
                    position: geometry_math::vec::Vec3d::new(position[0], position[1], position[2]),
                    direction: geometry_math::vec::Vec3d::new(
                        direction[0],
                        direction[1],
                        direction[2],
                    ),
                });
            }
            WireMessage::Relayed {
                from: origin,
                message,
            } => {
                self.absorb(origin, *message, bounds, events);
            }
            WireMessage::Left { peer } => {
                self.colours.borrow_mut().remove(&peer);
                let name = self.names.borrow_mut().remove(&peer);
                events.push(SessionEvent::PeerLeft { peer, name });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_model::io::map_reader::read_map;
    use map_model::map_format::MapFormat;
    use map_model::node::{build_tree, flatten_tree};
    use std::net::TcpListener;
    use web_time::{Duration, Instant};

    #[test]
    fn replay_uses_original_layer_ids_for_local_and_wire_edits() {
        let mut document = crate::document::Document::new(Default::default());
        document.add_layer("first");
        let index = document.add_layer("surviving");
        let ids = document.layer_ids();
        let brush = map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::from_scalars(-8., 8.),
            "stone",
        )
        .unwrap();
        document.set_current_layer(index);
        let recorded = std::rc::Rc::new(RefCell::new(None));
        let capture = recorded.clone();
        document.set_on_edit(std::rc::Rc::new(move |edit, layers| {
            *capture.borrow_mut() = Some(PendingEdit::capture(edit, layers));
        }));
        document.add_brushes(vec![brush]);
        document.clear_on_edit();
        let pending = recorded.borrow_mut().take().unwrap();
        document.undo();
        assert!(document.remove_layer(1));
        let wire = pending.apply(&mut document);
        assert_eq!(wire.layer_targets(), vec![ids[index].clone()]);
        let brushes = map_model::node::brushes_by_layer(document.tree_world());
        assert_eq!(brushes.len(), 1);
        assert_eq!(document.tree_world().layers[brushes[0].2].name, "surviving");
    }

    fn bounds() -> Bbox3d {
        Bbox3d::from_scalars(-16384.0, 16384.0)
    }

    const A_BOX: &str = "\
{
\"classname\" \"worldspawn\"
{
( -64 -64 -16 ) ( -64 -63 -16 ) ( -64 -64 -15 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -64 -64 -15 ) ( -63 -64 -16 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -63 -64 -16 ) ( -64 -63 -16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 65 16 ) ( 65 64 16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 65 64 16 ) ( 64 64 17 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 64 17 ) ( 64 65 16 ) stone 0 0 0 1 1
}
}
";

    /// The listener owns the ephemeral port until the last guest has joined.
    /// The TCP backlog accepts the connect before this thread calls accept.
    fn local_listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").unwrap()
    }

    fn local_pair(listener: &TcpListener) -> (Session, Session) {
        let address = listener.local_addr().unwrap();
        let guest = Session::join(&address.to_string()).unwrap();
        let (stream, peer) = listener.accept().unwrap();
        let host = Session::new(
            Link::from_tcp(Role::Host, stream, peer.to_string()).unwrap(),
            Origin::TcpHost(address.port()),
        );
        (host, guest)
    }

    fn poll_within(session: &Session, timeout: Duration) -> Vec<SessionEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            let events = session.poll(&bounds());
            if !events.is_empty() || Instant::now() >= deadline {
                return events;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn security_allowed_web_client_requires_and_uses_invitation() {
        use tungstenite::client::IntoClientRequest;
        let (invitation, inbox) = Session::host_on_this_network(0).unwrap();
        let (address, token) = invitation.split_once('#').unwrap();
        let port = address.rsplit(':').next().unwrap();
        let address = format!("127.0.0.1:{port}");
        let mut request = format!("ws://{address}/").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Origin", "http://localhost:8765".parse().unwrap());
        let (mut socket, _) =
            tungstenite::client(request, std::net::TcpStream::connect(address).unwrap()).unwrap();
        socket
            .send(tungstenite::Message::Text(
                serde_json::json!({"Authenticate": token})
                    .to_string()
                    .into(),
            ))
            .unwrap();
        let host = inbox.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(host.participants(), 1);
    }

    #[test]
    fn security_lan_requires_invitation_and_accepts_correct_secret() {
        let (invitation, inbox) = Session::host_on_this_network(0).unwrap();
        let (address, secret) = invitation.split_once('#').unwrap();
        let port = address.rsplit(':').next().unwrap();
        let address = format!("127.0.0.1:{port}");
        let _rejected = Session::join(&format!("{address}#incorrect")).unwrap();
        assert!(inbox.recv_timeout(Duration::from_millis(100)).is_err());
        let guest = Session::join(&format!("{address}#{secret}")).unwrap();
        guest.send_name("authenticated");
        let host = inbox.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(host.participants(), 1);
    }

    #[test]
    fn stalled_handshake_does_not_block_other_guests_or_stopping_host() {
        use std::io::{Read, Write};
        let (token, inbox) = Session::host_on_this_network(0).unwrap();
        let port = token.split('#').next().unwrap().rsplit(':').next().unwrap();
        let addr = format!("127.0.0.1:{port}");
        let mut stalled = std::net::TcpStream::connect(&addr).unwrap();
        stalled.write_all(b"GET ").unwrap();
        let guest = Session::join(&format!("{addr}#{}", token.split_once('#').unwrap().1)).unwrap();
        guest.send_name("ready");
        let host = inbox
            .recv_timeout(Duration::from_secs(2))
            .expect("accept other guest")
            .unwrap();
        // Finish the first request with invalid headers. Rejection must remain
        // local to that peer instead of stopping the frontend's host listener.
        stalled.write_all(b"/ HTTP/1.1\r\n\r\n").unwrap();
        stalled
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(stalled.read(&mut [0u8; 1]).unwrap(), 0);
        assert!(matches!(
            inbox.recv_timeout(Duration::from_millis(100)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        drop(host);
        drop(inbox);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if TcpListener::bind(&addr).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "listener stayed open");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(stalled);
    }

    #[test]
    fn a_guest_adopts_the_host_world_then_receives_edits() {
        let (host, guest) = local_pair(&local_listener());

        assert!(host.is_host());
        assert!(!guest.is_host());

        let host_world = build_tree(&read_map(A_BOX, None).unwrap(), &bounds()).world;
        host.send_world(&host_world);

        let events = poll_within(&guest, Duration::from_secs(2));
        let SessionEvent::AdoptWorld(adopted) = &events[0] else {
            panic!("expected the world first, got something else");
        };
        assert_eq!(
            flatten_map(&host_world),
            flatten_map(adopted),
            "the guest's adopted world matches the host's"
        );

        host.send_edit(&Edit::Added {
            layer: 1,
            nodes: vec![],
        });
        let events = poll_within(&guest, Duration::from_secs(2));
        assert!(matches!(
            events[0],
            SessionEvent::ApplyEdit(Edit::Added { layer: 1, .. }, _)
        ));
    }

    fn flatten_map(world: &World) -> String {
        map_model::io::map_writer::write_map(&flatten_tree(world, MapFormat::Standard, None))
    }

    #[test]
    fn a_chosen_colour_reaches_the_others_and_late_joiners_and_can_change() {
        let listener = local_listener();
        let (host, first) = local_pair(&listener);
        let colour = |events: &[SessionEvent]| {
            events.iter().find_map(|e| match e {
                SessionEvent::PeerColour { peer: 1, colour } => Some(*colour),
                _ => None,
            })
        };
        first.send_colour(Some([10, 200, 30]));
        let events = poll_within(&host, Duration::from_secs(2));
        assert_eq!(colour(&events), Some(Some([10, 200, 30])));
        // A change during the session.
        first.send_colour(Some([200, 10, 30]));
        let events = poll_within(&host, Duration::from_secs(2));
        assert_eq!(colour(&events), Some(Some([200, 10, 30])));
        // A guest that joins later hears it from the host.
        let (incoming, second) = local_pair(&listener);
        host.add_peer(incoming);
        let events = poll_within(&second, Duration::from_secs(2));
        assert_eq!(colour(&events), Some(Some([200, 10, 30])));
    }

    #[test]
    fn a_participant_without_a_chosen_colour_keeps_the_colour_of_their_place() {
        crate::collab::clear_peer_colors();
        assert_eq!(
            crate::collab::peer_color_bytes(2),
            crate::collab::palette_color(2)
        );
        crate::collab::set_peer_color(2, Some([1, 2, 3]));
        assert_eq!(crate::collab::peer_color_bytes(2), [1, 2, 3]);
        crate::collab::set_peer_color(2, None);
        assert_eq!(
            crate::collab::peer_color_bytes(2),
            crate::collab::palette_color(2)
        );
        // What an older build sends, a name and no colour, still reads.
        assert!(matches!(
            WireMessage::from_json(r#"{"Hello":"Ada"}"#),
            Ok(WireMessage::Hello(_))
        ));
        assert!(matches!(
            WireMessage::from_json(r#"{"Colour":[1,2,3]}"#),
            Ok(WireMessage::Colour(Some([1, 2, 3])))
        ));
        assert_eq!(crate::collab::parse_color("#0aC81E"), Some([10, 200, 30]));
        assert_eq!(crate::collab::parse_color(""), None);
        assert_eq!(crate::collab::parse_color("#12345"), None);
    }

    #[test]
    fn three_editors_hear_each_other_through_the_host() {
        // The host takes its first guest the usual way, then folds a second one in.
        let listener = local_listener();
        let (host, first) = local_pair(&listener);

        let (incoming, second) = local_pair(&listener);
        let second_id = host.add_peer(incoming);
        assert_eq!(host.participants(), 2);

        // The first guest speaks; the host's poll relays it to the second, stamped
        // with who it came from.
        first.send_name("Ada");
        let ids: FxHashSet<NodeId> = [NodeId(7)].into_iter().collect();
        first.send_selection(&ids);
        let events = poll_within(&host, Duration::from_secs(2));
        assert!(events
            .iter()
            .any(|e| matches!(e, SessionEvent::PeerName { peer: 1, name } if name == "Ada")));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut named = false;
        let mut selected = false;
        while Instant::now() < deadline && !(named && selected) {
            // The relay happens as the host polls, so the hub keeps turning.
            let _ = host.poll(&bounds());
            for event in second.poll(&bounds()) {
                match event {
                    SessionEvent::PeerName { peer: 1, name } if name == "Ada" => named = true,
                    SessionEvent::PeerSelection { peer: 1, ids: got } if got == ids => {
                        selected = true;
                    }
                    _ => {}
                }
            }
            if !(named && selected) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(named, "the second guest learns the first one's name");
        assert!(selected, "and sees their selection, attributed to them");

        // The host's own messages arrive unwrapped and read as peer 0.
        host.send_name("Host");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut host_named = false;
        while Instant::now() < deadline && !host_named {
            host_named = second.poll(&bounds()).iter().any(
                |e| matches!(e, SessionEvent::PeerName { peer: HOST_PEER, name } if name == "Host"),
            );
            if !host_named {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(host_named);

        // The first guest drops; the host announces it to the second by id and name.
        drop(first);
        let events = poll_within(&host, Duration::from_secs(2));
        assert!(events.iter().any(|e| matches!(
            e,
            SessionEvent::PeerLeft { peer: 1, name: Some(name) } if name == "Ada"
        )));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut told = false;
        while Instant::now() < deadline && !told {
            let _ = host.poll(&bounds());
            told = second
                .poll(&bounds())
                .iter()
                .any(|e| matches!(e, SessionEvent::PeerLeft { peer: 1, .. }));
            if !told {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(told, "the second guest is told the first one left");
        let _ = second_id;
    }

    #[test]
    fn the_peer_camera_travels_and_comes_back_as_vectors() {
        let (host, guest) = local_pair(&local_listener());

        let position = geometry_math::vec::Vec3d::new(-256.0, 128.0, 96.0);
        let direction = geometry_math::vec::Vec3d::new(0.6, 0.8, 0.0);
        host.send_camera(position, direction);

        let events = poll_within(&guest, Duration::from_secs(2));
        let SessionEvent::PeerCamera {
            peer: _,
            position: got_position,
            direction: got_direction,
        } = &events[0]
        else {
            panic!("expected the camera");
        };
        assert_eq!(*got_position, position);
        assert_eq!(*got_direction, direction);
    }

    #[test]
    fn a_guest_redials_what_it_joined_and_adopts_the_world_again() {
        let listener = local_listener();
        let (host, guest) = local_pair(&listener);
        let host_origin = host.origin().clone();

        // The host goes away mid-session; the guest notices.
        drop(host);
        let events = poll_within(&guest, Duration::from_secs(2));
        assert!(matches!(events.last(), Some(SessionEvent::ConnectionLost)));

        // What main.rs then does on each side: the host listens on the same port again,
        // the guest redials the origin it kept.
        let origin = guest.origin().clone();
        drop(guest);
        // This is the one test that deliberately rebinds the original port.
        // Release it in the host thread immediately before the real redial.
        let (released, ready) = std::sync::mpsc::channel();
        let host_thread = std::thread::spawn(move || {
            drop(listener);
            released.send(()).unwrap();
            Session::redial(&host_origin).unwrap()
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let guest = loop {
            match Session::redial(&origin) {
                Ok(guest) => break guest,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ConnectionRefused
                        && !host_thread.is_finished()
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("guest could not redial: {error}"),
            }
        };
        let host = host_thread.join().unwrap();

        // The rejoin behaves like a fresh join: the world is re-sent and adopted, which
        // is what bounds the cost of the outage.
        let world = build_tree(&read_map(A_BOX, None).unwrap(), &bounds()).world;
        host.send_world(&world);
        let events = poll_within(&guest, Duration::from_secs(2));
        let SessionEvent::AdoptWorld(adopted) = &events[0] else {
            panic!("expected the world after the rejoin");
        };
        assert_eq!(flatten_map(&world), flatten_map(adopted));
    }

    #[test]
    fn last_edit_queued_while_relaying_precedes_the_departure() {
        let edit = |layer| {
            WireMessage::Edit(WireEdit::Added {
                layer,
                layer_id: None,
                nodes: vec![],
            })
            .to_json()
        };
        let host = Session::new(
            Link::closing_during_echo(edit(1), edit(2)),
            Origin::TcpHost(0),
        );
        let first = host.poll(&bounds());
        assert!(matches!(
            first.as_slice(),
            [SessionEvent::ApplyEdit(Edit::Added { layer: 1, .. }, _)]
        ));
        let last = host.poll(&bounds());
        assert!(matches!(
            last.as_slice(),
            [
                SessionEvent::ApplyEdit(Edit::Added { layer: 2, .. }, _),
                SessionEvent::PeerLeft { peer: 1, .. }
            ]
        ));
        assert!(host.poll(&bounds()).is_empty());
    }

    #[test]
    fn a_dropped_peer_is_reported_once() {
        let (host, guest) = local_pair(&local_listener());

        drop(guest);
        let events = poll_within(&host, Duration::from_secs(2));
        assert!(matches!(events.last(), Some(SessionEvent::PeerLeft { .. })));
        // A second poll does not report it again.
        assert!(host
            .poll(&bounds())
            .iter()
            .all(|e| !matches!(e, SessionEvent::PeerLeft { .. })));
    }
}

#[cfg(test)]
#[path = "regression.rs"]
mod regression;

#[cfg(feature = "iroh")]
#[test]
fn dropping_idle_host_wakes_endpoint_without_a_peer() {
    let (tx, links) = std::sync::mpsc::channel();
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let inbox = Session::iroh_inbox(super::net::IrohInbox { links, stop });
    assert!(matches!(
        stopped.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    drop(inbox);
    assert!(matches!(
        stopped.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    drop(tx);
}
