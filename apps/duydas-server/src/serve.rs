//! The server's connections (ADR 0070): TLS, HTTP and WebSocket on the event loop, with the
//! gateway behind them and the database beside them.
//!
//! `GET /v1/gateway` becomes a WebSocket if it comes with an access token as
//! `Authorization: Bearer`. `GET /v1/voice` does with the ticket of a place in a call, whose voice then
//! goes through it (ADR 0120). The other requests are in `web` (ADR 0071).

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io;
use std::mem;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::{self, Fields, Request};
use duydas_net::server::{self, Closed, Connections, Handle, Id, Link, Server, Service};
use duydas_net::tls::{ServerConfig, Stream};
use duydas_net::websocket::{self, Accept, Code, Limits};
use duydas_postgres::Pool;
use duydas_sys::{crypto, files};

use crate::account::SessionId;
use crate::gateway::{Act, Done, Failure, Frame, Gateway, Job, VoiceTicket};
use crate::jobs;
use crate::limit::Limit;
use crate::password::Passwords;
use crate::store::LogId;
use crate::voice::{self, Calls, Voice};
pub use crate::web::Rules;
use crate::web::{
    self, Answer, Asked, Changed, Place, REMEMBERED, Step, Ticket, WIDTHS, Web, bearer,
};

/// Where the gateway is.
pub const GATEWAY: &str = "/v1/gateway";

/// Where a call's voice goes if it cannot go over UDP (ADR 0120).
pub const VOICE: &str = "/v1/voice";
/// The longest datagram of a call's voice. Over UDP none of this length would get through a usual
/// network in one piece.
const DATAGRAM: usize = 2048;
/// What may wait for a client, here and in the system, before its voice is dropped: about two seconds
/// of one speaker.
const VOICE_UNSENT: usize = 8 * 1024;
const VOICE_BUFFER: u32 = 8 * 1024;

/// What the link is given at once: a page of long messages is more than it takes.
const PIECE: usize = 16 * 1024;
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(10);
/// What may wait for a client in the event loop. One that has more waiting gets no events until
/// it has taken it.
const UNSENT: usize = 256 * 1024;
/// How long a peer may take for what waits for it when its connection is to end.
const LEAVE_WITHIN: Duration = Duration::from_secs(10);
/// How long a client may take for its answers, once more than this waits for it. Less is not worth
/// a look.
const TAKE_WITHIN: Duration = Duration::from_secs(60);
const LONG: usize = 16 * 1024;
/// What a client may send while its request is being done. More has to wait.
const EARLY: usize = 16 * 1024;

/// Something that the server's other parts tell the gateway.
pub struct News(Inner);

enum Inner {
    Done(Done<Id>),
    Ended(Vec<SessionId>),
    Changed(i64),
    AllChanged,
    Certificate(Arc<ServerConfig>),
    /// What follows for a request, and whether the database was busy with it until now.
    Step(Id, Ticket, Step, bool),
    Voice(voice::News),
    /// The gateway wants to tell many of what changed in calls.
    TellCalls,
    /// There is little room left for new connections.
    Crowded,
    /// A password could not be checked or hashed.
    NotHashed(crypto::Error),
}

impl News {
    /// These sessions are over. Their connections are closed.
    #[must_use]
    pub fn ended(sessions: Vec<SessionId>) -> Self {
        Self(Inner::Ended(sessions))
    }

    /// This user was taken into a channel or out of one, or a session of theirs ended, or nobody
    /// knows, as the connection to the database broke. What they may read is looked up again.
    #[must_use]
    pub fn changed(user: i64) -> Self {
        Self(Inner::Changed(user))
    }

    /// Nobody knows what changed, and for whom. All who are connected are looked up again.
    #[must_use]
    pub fn all_changed() -> Self {
        Self(Inner::AllChanged)
    }

    /// The server's certificate from now on. Connections that are open keep theirs, and a server
    /// without TLS stays without.
    #[must_use]
    pub fn certificate(tls: Arc<ServerConfig>) -> Self {
        Self(Inner::Certificate(tls))
    }
}

impl fmt::Debug for News {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Inner::Done(_) => "News(Done)",
            Inner::Ended(_) => "News(Ended)",
            Inner::Changed(_) => "News(Changed)",
            Inner::AllChanged => "AllChanged",
            Inner::Certificate(_) => "News(Certificate)",
            Inner::Step(..) => "News(Step)",
            Inner::Voice(_) => "News(Voice)",
            Inner::TellCalls => "News(TellCalls)",
            Inner::Crowded => "News(Crowded)",
            Inner::NotHashed(_) => "News(NotHashed)",
        })
    }
}

/// What the operator should know. It can come with every request, so whoever writes it down does
/// so now and then only.
#[derive(Debug)]
#[non_exhaustive]
pub enum Notice<'a> {
    /// The proxy did not say, or not readably, where a request came from. All such requests count
    /// as from one address.
    NoAddress,
    /// A request from this machine says that it came through a proxy, but
    /// [`Rules::behind_proxy`] is off. All clients count as one address then.
    UnknownProxy,
    /// One address has as many connections as it may, so another of its connections was refused.
    CrowdedAddress(usize),
    /// One address makes new connections too fast, so one of them was refused.
    HastyAddress,
    /// There are so many connections that the oldest without a session are closed for new ones.
    Crowded,
    /// So many requests wait for the database that another one was refused.
    BusyDatabase,
    /// A password could not be checked or hashed, so somebody could not sign in.
    NotHashed(crypto::Error),
    /// The system did not let the server accept a connection, or wait on it.
    NotAccepted(&'a io::Error),
    /// Only so many clients can be connected at a time, as the system does not let the server have
    /// more files open.
    FewClients(usize),
}

/// Files that the server may have open besides the sockets of its clients, of the pool and those
/// it listens on. It needs far fewer.
const OWN_FILES: usize = 64;

/// What part of the connections one address may have at once. A whole community can be behind one
/// address, but none may keep everybody else out. A larger network of IPv6 may have twice as much,
/// and an even larger one twice as much again: one line can have them all, but so can many people.
const SHARE: usize = 8;

/// How many new connections an address may make at once, and how long until it may make another.
/// Each one costs a handshake.
const ARRIVALS: u32 = 2048;
const ARRIVES_EACH: Duration = Duration::from_millis(50);

/// How often all strangers are looked at while too few of them can be closed.
const CLEARS_EACH: Duration = Duration::from_millis(50);

type Tell = Box<dyn FnMut(Notice<'_>) + Send>;

/// The database that the server keeps everything in.
#[derive(Debug)]
pub struct Database {
    pub pool: Pool,
    /// What [`log_id`](crate::store::log_id) gives for it.
    pub log: LogId,
}

/// Makes the server. Other parts reach it with [`Server::handle`].
///
/// Without `tls`, tokens and messages go over the network as they are. That is for a proxy on the
/// same machine that does TLS itself.
///
/// Without `calls`, the server has no voice.
///
/// The gateway and the requests use up to 18 of the pool's connections at once. With fewer, they
/// wait for each other.
///
/// The process may have more files open after this, if the system lets it: each client is one. A
/// part of them is kept for the pool, or a server with many clients could not reach the database
/// any more after a connection to it breaks.
///
/// `tell` is called in the event loop's thread, so it has to return quickly.
///
/// # Errors
///
/// The system's.
pub fn server(
    listeners: Vec<TcpListener>,
    Database { pool, log }: Database,
    passwords: Passwords,
    tls: Option<Arc<ServerConfig>>,
    rules: Rules,
    calls: Option<Calls>,
    mut tell: impl FnMut(Notice<'_>) + Send + 'static,
) -> io::Result<Server<Site>> {
    let mut options = server::Options {
        unsent: UNSENT,
        finish_within: LEAVE_WITHIN,
        ..server::Options::default()
    };
    if let Some(connections) = rules.connections {
        options.connections = connections;
    }
    let own = pool.connections() + listeners.len() + OWN_FILES;
    // If the system does not say, it will when there are too many.
    if let Ok(Some(files)) = files::allow_open((options.connections + own) as u64) {
        let clients = usize::try_from(files).map_or(usize::MAX, |files| files.saturating_sub(own));
        if clients < options.connections {
            options.connections = clients.max(1);
            tell(Notice::FewClients(options.connections));
        }
    }
    // Those that come through a proxy all have its address. It has to count them itself.
    let crowd = Crowd::new(options.connections, rules.behind_proxy);
    let handle = Arc::new(OnceLock::new());
    let most_in_call = calls.as_ref().map_or(0, |calls| calls.most_in_call);
    let is_over = Arc::new(AtomicBool::new(false));
    let voice = calls.map(|calls| {
        let handle: Arc<OnceLock<Handle<News>>> = Arc::clone(&handle);
        let is_over = Arc::clone(&is_over);
        Voice::start(calls, move |news| {
            // Before there is a handle nobody is in a call, so there is only this to tell.
            if matches!(news, voice::News::Over) {
                is_over.store(true, Ordering::SeqCst);
            }
            if let Some(handle) = handle.get() {
                let _ = handle.send(News(Inner::Voice(news)));
            }
        })
    });
    let site = Site {
        gateway: Gateway::new(log, rules.room.longest, most_in_call),
        voice: voice.transpose()?,
        web: Web::new(rules),
        crowd,
        pool,
        passwords,
        tls,
        handle: Arc::clone(&handle),
        tell: Box::new(tell),
    };
    let server = Server::new(listeners, site, options)?;
    let _ = handle.set(server.handle());
    if is_over.load(Ordering::SeqCst) {
        let _ = server.handle().send(News(Inner::Voice(voice::News::Over)));
    }
    Ok(server)
}

/// What the server does with its connections.
pub struct Site {
    gateway: Gateway<Id>,
    voice: Option<Voice>,
    web: Web<Id>,
    crowd: Crowd,
    pool: Pool,
    passwords: Passwords,
    tls: Option<Arc<ServerConfig>>,
    handle: Arc<OnceLock<Handle<News>>>,
    tell: Tell,
}

impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Site").finish_non_exhaustive()
    }
}

/// Who is connected.
struct Crowd {
    /// Where they are, unless all come through a proxy.
    origins: Option<Origins>,
    all: usize,
    /// As many as there can be.
    connections: usize,
    /// Those that have shown no token or ticket for a WebSocket, the oldest first.
    strangers: BTreeSet<Id>,
    /// The event loop was asked to make room, and has not done it yet.
    is_clearing: bool,
    /// Too few could be closed the last time, so it is not tried again before this.
    rests_until: Option<Instant>,
}

impl Crowd {
    fn new(connections: usize, behind_proxy: bool) -> Self {
        Self {
            origins: (!behind_proxy).then(|| Origins::new(connections)),
            all: 0,
            connections,
            strangers: BTreeSet::new(),
            is_clearing: false,
            rests_until: None,
        }
    }

    /// Takes another one in, or says why not.
    fn enter(&mut self, id: Id, place: Place, now: Instant) -> Result<(), Notice<'static>> {
        if let Some(origins) = &mut self.origins {
            origins.enter(place, now)?;
        }
        self.all += 1;
        self.strangers.insert(id);
        Ok(())
    }

    /// How many of the strangers that came first are to go, and how many of the last ones stay
    /// whatever they do.
    fn surplus(&self) -> (usize, usize) {
        surplus(self.connections, self.all, self.strangers.len())
    }

    /// Whether nobody else gets in.
    fn is_full(&self) -> bool {
        self.all >= self.connections
    }

    /// Whether the event loop has to be asked to make room.
    fn needs_room(&mut self, now: Instant) -> bool {
        // Nobody comes once it is full, so then it cannot wait for the next one.
        let rests = !self.is_full() && self.rests_until.is_some_and(|until| now < until);
        !rests && self.surplus().0 > 0 && !mem::replace(&mut self.is_clearing, true)
    }

    fn leave(&mut self, id: Id, place: Place) {
        self.strangers.remove(&id);
        self.all -= 1;
        if let Some(origins) = &mut self.origins {
            origins.leave(place);
        }
    }
}

/// How many connections come from each address, and from each of the larger networks around it.
struct Origins([Networks; WIDTHS]);

/// Those of one size.
struct Networks {
    /// What each of them may have.
    most: usize,
    here: HashMap<Place, usize>,
    arrivals: Limit<Place>,
}

impl Origins {
    fn new(connections: usize) -> Self {
        Self(std::array::from_fn(|width| {
            let times = 1 << width;
            Networks {
                most: (connections * times).div_ceil(SHARE),
                here: HashMap::new(),
                arrivals: Limit::new(
                    ARRIVALS * times as u32,
                    ARRIVES_EACH / times as u32,
                    REMEMBERED,
                ),
            }
        }))
    }

    /// Takes another one in, or says why not.
    fn enter(&mut self, place: Place, now: Instant) -> Result<(), Notice<'static>> {
        // All are asked first, so that whoever is refused takes nothing from anyone.
        for (networks, place) in self.0.iter().zip(place.networks()) {
            if networks
                .here
                .get(&place)
                .is_some_and(|here| *here >= networks.most)
            {
                return Err(Notice::CrowdedAddress(networks.most));
            }
            if networks.arrivals.wait(&place, now).is_some() {
                return Err(Notice::HastyAddress);
            }
        }
        for (networks, place) in self.0.iter_mut().zip(place.networks()) {
            *networks.here.entry(place).or_default() += 1;
            networks.arrivals.take(place, now);
        }
        Ok(())
    }

    fn leave(&mut self, place: Place) {
        for (networks, place) in self.0.iter_mut().zip(place.networks()) {
            if let Some(here) = networks.here.get_mut(&place) {
                *here -= 1;
                if *here == 0 {
                    networks.here.remove(&place);
                }
            }
        }
    }
}

/// What [`Crowd::surplus`] says, where `all` of so many possible connections are taken, and so many
/// of these by strangers.
///
/// An eighth of all connections is kept free of strangers. But where those who are signed in have
/// that too, someone who is about to sign in still needs a moment, so half of it is for the last
/// ones that came. If nobody else could even get in, only the very last one stays.
fn surplus(connections: usize, all: usize, strangers: usize) -> (usize, usize) {
    let (free, signed_in) = (connections / SHARE, all - strangers);
    let last = (free / 2).max(1);
    let most = (connections - free).saturating_sub(signed_in).max(last);
    let stay = if all >= connections { 1 } else { last };
    if strangers > most {
        // Some more, so that this is not done for each one that comes.
        ((strangers - most + most / 8).min(strangers - stay), stay)
    } else if all >= connections && strangers > 1 {
        (1, stay)
    } else {
        (0, stay)
    }
}

/// A client, or someone who may become one.
pub struct Visitor {
    stream: Stream,
    peer: SocketAddr,
    /// Where its last request came from.
    place: Place,
    talk: Talk,
    /// What was written, as it goes to the peer, and how much of it the link took.
    out: Vec<u8>,
    taken: usize,
    /// The gateway knows that there is more than the link takes.
    lagging: bool,
    /// Nothing more is said or read. The connection closes once the link took the rest.
    ending: bool,
    /// When it is dropped, however much it still has to take. It is there once the connection is to
    /// end.
    until: Option<Instant>,
    /// Much waits for it. That counts for this address until the system has it all, or its time is
    /// over.
    taking: Option<(Place, Instant)>,
    /// One of its answers is long by itself, which only someone who is signed in gets.
    has_long_answer: bool,
    /// It sends nothing more. Most likely nobody waits for the answer.
    left: bool,
}

impl fmt::Debug for Visitor {
    /// Without what waits to be sent, or was not read yet.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Visitor").finish_non_exhaustive()
    }
}

enum Talk {
    /// There may be a request whose body is still to come.
    Http(http::Connection, Option<Asked>),
    /// A request is being done.
    Working(http::Connection),
    /// The database is asked about the token, which came from this address.
    Entering(http::Connection, Accept, Place),
    WebSocket(websocket::Connection),
    /// Only for a moment, while it changes.
    Gone,
}

/// What is lost with a connection.
enum Loss {
    Nothing,
    /// A request that is still coming, or short answers. Anyone can send the beginning of a
    /// request, or ask for what is not there and read nothing, so this does not always count.
    Request,
    /// Work that the server has done for it, or is doing.
    Work,
}

impl Visitor {
    /// Writes for the peer. A stream that failed has nobody to write to.
    fn say(&mut self, output: &[u8]) {
        let _ = self.stream.send(output, &mut self.out);
    }

    /// What is lost if it is closed.
    fn loses(&self, link: &Link<'_>) -> Loss {
        let waits = self.out.len() - self.taken + link.unsent();
        match &self.talk {
            Talk::Http(_, None) if waits == 0 && self.stream.input().is_empty() => Loss::Nothing,
            Talk::Http(..) if !self.has_long_answer => Loss::Request,
            _ => Loss::Work,
        }
    }

    /// Hands the link what was written, as far as there is room. Says whether that was all.
    fn write(&mut self, link: &mut Link<'_>) -> bool {
        while self.taken < self.out.len() {
            let end = self.out.len().min(self.taken + PIECE);
            if link.send(&self.out[self.taken..end]).is_err() {
                return false;
            }
            self.taken = end;
        }
        self.out.clear();
        self.out.shrink_to(0);
        self.taken = 0;
        true
    }

    /// Closes the WebSocket, if it is one and open.
    fn close(&mut self, code: Code, why: &str, now: Instant) {
        if let Talk::WebSocket(websocket) = &mut self.talk {
            let mut out = Vec::new();
            websocket.close(&mut out, code, why, now);
            self.say(&out);
        }
    }

    /// Answers the request for a WebSocket, as any other: a client believes a refusal only if it is
    /// written as the server writes them, and not if a proxy on the way made it up.
    fn answer(&mut self, answer: &Answer) {
        if let Talk::Entering(http, ..) = &mut self.talk {
            let mut out = Vec::new();
            http.close_after_response();
            respond(http, &mut out, answer);
            self.say(&out);
        }
    }
}

/// A step of a request that is being done elsewhere. Whatever becomes of it, the event loop hears
/// of it once.
struct Work {
    handle: Arc<OnceLock<Handle<News>>>,
    id: Id,
    ticket: Option<Ticket>,
    database: bool,
}

impl Work {
    /// Tells why no password could be checked or hashed, which the client does not hear.
    fn failed<T>(&self, result: &Result<T, crypto::Error>) {
        if let Err(error) = result
            && let Some(handle) = self.handle.get()
        {
            let _ = handle.send(News(Inner::NotHashed(*error)));
        }
    }

    fn tell(&mut self, step: Step) {
        if let Some(ticket) = self.ticket.take()
            && let Some(handle) = self.handle.get()
        {
            let _ = handle.send(News(Inner::Step(self.id, ticket, step, self.database)));
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.tell(Step::Answer(Answer::failed()));
    }
}

/// Writes the answer to a request.
fn respond(http: &mut http::Connection, out: &mut Vec<u8>, answer: &Answer) {
    let (now, status) = (SystemTime::now(), answer.status());
    let _ = answer.with_fields(|fields| http.respond(out, now, status, fields, answer.body()));
}

/// The connections that can be reached at the moment.
enum Reach<'a, 'b> {
    One(Id, &'a mut Visitor, &'a mut Link<'b>),
    All(&'a mut Connections<'b, Visitor>),
    None,
}

impl Reach<'_, '_> {
    /// Does something with a connection, unless it is gone.
    fn with(&mut self, id: Id, act: impl FnOnce(&mut Visitor, &mut Link<'_>)) {
        match self {
            Self::One(this, visitor, link) if *this == id => act(visitor, link),
            // The gateway has nothing to do for others then, which its tests check.
            Self::One(..) | Self::None => debug_assert!(false, "a connection that is not at hand"),
            Self::All(connections) => {
                if let Some((visitor, mut link)) = connections.get(id) {
                    act(visitor, &mut link);
                }
            }
        }
    }
}

/// A job on its way to the database. Whatever becomes of it, the gateway hears of it once.
struct Errand {
    handle: Arc<OnceLock<Handle<News>>>,
    /// What it hears if the job is dropped.
    otherwise: Option<Done<Id>>,
}

impl Errand {
    fn tell(&mut self, done: Done<Id>) {
        self.otherwise = None;
        if let Some(handle) = self.handle.get() {
            let _ = handle.send(News(Inner::Done(done)));
        }
    }
}

impl Drop for Errand {
    fn drop(&mut self) {
        if let Some(done) = self.otherwise.take() {
            self.tell(done);
        }
    }
}

impl Site {
    /// Gives the database a job. This never waits.
    fn run(&self, job: Job<Id>) {
        let mut errand = Errand {
            handle: Arc::clone(&self.handle),
            otherwise: Some(job.failed(Failure::NotDone)),
        };
        // If the pool does not take it, it drops the errand.
        let _ = self.pool.run(move |connection| {
            if let Ok(connection) = connection {
                errand.otherwise = Some(job.failed(Failure::Unknown));
                let done = jobs::perform(job, connection);
                errand.tell(done);
            }
        });
    }

    /// Goes on with a request. This never waits.
    fn go_on(&mut self, id: Id, ticket: Ticket, step: Step, reach: &mut Reach<'_, '_>) {
        let mut work = Work {
            handle: Arc::clone(&self.handle),
            id,
            ticket: Some(ticket),
            database: false,
        };
        let step = match &mut work.ticket {
            Some(ticket) => self.web.limit(ticket, step, Instant::now()),
            None => step,
        };
        // If there is no room for it, the work is dropped, which tells.
        match step {
            Step::Database(query) => {
                if let Some(ticket) = work.ticket.take()
                    && let Err((_, ticket)) = self.web.wait_for_database(id, ticket, query)
                {
                    work.ticket = Some(ticket);
                    (self.tell)(Notice::BusyDatabase);
                }
                self.ask_database();
            }
            Step::Check {
                user,
                password,
                then,
            } => {
                let stored = user.as_ref().map(|(_, stored)| stored.clone());
                let done = move |result| {
                    work.failed(&result);
                    work.tell(web::checked(user, then, result));
                };
                let _ = self.passwords.check(stored, password, done);
            }
            Step::Hash { password, then } => {
                let done = move |result| {
                    work.failed(&result);
                    work.tell(web::hashed(then, result));
                };
                let _ = self.passwords.hash(password, done);
            }
            Step::Answer(answer) => {
                if let Some(ticket) = work.ticket.take() {
                    self.finish(id, &ticket, &answer, reach);
                }
            }
        }
    }

    /// Gives the database the requests that it may have.
    fn ask_database(&mut self) {
        while let Some((id, ticket, query)) = self.web.next() {
            let mut work = Work {
                handle: Arc::clone(&self.handle),
                id,
                ticket: Some(ticket),
                database: true,
            };
            let _ = self.pool.run(move |connection| {
                if let Ok(connection) = connection {
                    work.tell(web::perform(query, connection));
                }
            });
        }
    }

    /// A request is done, whether its client is still there or not.
    fn finish(&mut self, id: Id, ticket: &Ticket, answer: &Answer, reach: &mut Reach<'_, '_>) {
        self.web.finish(ticket, answer);
        self.gateway.ended(&answer.ended);
        if let Some(session) = answer.doubtful {
            self.gateway.doubt_session(session);
        }
        match &answer.changed {
            Some(Changed::User(user)) => self.gateway.changed(*user),
            Some(Changed::Log(logged)) => {
                self.gateway.logged(logged.channel, logged.event.clone());
            }
            None => {}
        }
        reach.with(id, |visitor, link| {
            let http = match mem::replace(&mut visitor.talk, Talk::Gone) {
                Talk::Working(http) => http,
                other => {
                    visitor.talk = other;
                    return;
                }
            };
            let mut out = Vec::new();
            let mut http = http;
            if self.crowd.is_full() {
                // It may have been free when the request came.
                http.close_after_response();
            }
            respond(&mut http, &mut out, answer);
            visitor.has_long_answer |= answer.body().len() > LONG;
            visitor.talk = Talk::Http(http, None);
            visitor.say(&out);
            // The next request may be there already.
            self.read(visitor, link);
            // It may have been taken at once.
            visitor.has_long_answer &= visitor.taking.is_some();
        });
    }

    /// Does what the gateway asks for.
    fn follow(&mut self, reach: &mut Reach<'_, '_>) {
        loop {
            let acts = self.gateway.acts();
            if acts.is_empty() {
                return;
            }
            for act in acts {
                self.act(act, reach);
            }
        }
    }

    fn act(&mut self, act: Act<Id>, reach: &mut Reach<'_, '_>) {
        match act {
            Act::Run(job) => self.run(job),
            Act::Voice(command) => {
                if let Some(voice) = &self.voice {
                    voice.command(command);
                }
            }
            Act::Tunnel(id, datagram) => reach.with(id, |visitor, link| {
                // Late voice is of no use, and holds up what comes after it.
                let waits = |link: &Link<'_>| visitor.out.len() - visitor.taken + link.unsent();
                if waits(link) > VOICE_UNSENT {
                    // It may only be much for one turn.
                    link.flush();
                }
                let mut out = Vec::with_capacity(datagram.data().len() + 10);
                if waits(link) <= VOICE_UNSENT
                    && let Talk::WebSocket(websocket) = &mut visitor.talk
                    && websocket.send_binary(&mut out, datagram.data()).is_ok()
                {
                    visitor.say(&out);
                    self.hand_on(visitor, link);
                }
            }),
            Act::TellCalls => {
                if let Some(handle) = self.handle.get() {
                    let _ = handle.send(News(Inner::TellCalls));
                }
            }
            Act::Publish(to, Frame(frame)) => {
                // Written once for all of them.
                let mut message = Vec::with_capacity(frame.len() + 10);
                websocket::binary(&mut message, &frame);
                for id in to {
                    reach.with(id, |visitor, link| {
                        if let Talk::WebSocket(websocket) = &visitor.talk
                            && websocket.is_open()
                        {
                            visitor.say(&message);
                            self.hand_on(visitor, link);
                        }
                    });
                }
            }
            Act::Accept(id) => reach.with(id, |visitor, link| self.accept(visitor, link)),
            Act::Refuse(id) => reach.with(id, |visitor, link| {
                visitor.answer(&Answer::unauthorized());
                self.hand_on(visitor, link);
            }),
            Act::Defer(id) => reach.with(id, |visitor, link| {
                if let Talk::Entering(_, _, place) = visitor.talk {
                    self.web.token_was_not_wrong(place);
                }
                visitor.answer(&Answer::failed());
                self.hand_on(visitor, link);
            }),
            Act::Send(id, Frame(frame)) => reach.with(id, |visitor, link| {
                let mut out = Vec::with_capacity(frame.len() + 10);
                if let Talk::WebSocket(websocket) = &mut visitor.talk
                    && websocket.send_binary(&mut out, &frame).is_ok()
                {
                    visitor.say(&out);
                    self.hand_on(visitor, link);
                }
            }),
            Act::Close(id, code, why) => reach.with(id, |visitor, link| {
                visitor.close(code, why, link.now());
                self.hand_on(visitor, link);
            }),
        }
    }

    /// Hands the link what was written, and tells the gateway if it does not take all of it.
    fn hand_on(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        if !visitor.write(link) && !visitor.lagging {
            visitor.lagging = true;
            self.gateway.lagging(link.id());
        }
        self.settle(visitor, link);
    }

    /// The token is good, so the connection becomes a WebSocket.
    fn accept(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        let Talk::Entering(http, accept, place) = &mut visitor.talk else {
            return;
        };
        self.web.token_was_not_wrong(*place);
        self.crowd.strangers.remove(&link.id());
        let mut out = Vec::new();
        if accept.switch(http, &mut out).is_err() {
            self.gateway.closed(link.id());
            link.abort();
            return;
        }
        let websocket = websocket::Connection::new(Limits::default(), link.now());
        visitor.talk = Talk::WebSocket(websocket);
        visitor.say(&out);
        // A client may speak before it has the answer.
        self.read(visitor, link);
    }

    /// Reads all that came, once the link took the answers before. Otherwise a peer that speaks
    /// but does not listen would have its answers pile up.
    fn read(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        // What came before the stream failed still counts. If much waits for the client, it has to
        // take that before its next request is looked at.
        loop {
            let all = visitor.write(link);
            // Also if the link did not take all, as then the most waits.
            let holds = self.holds(visitor, link);
            let nothing = !visitor.stream.is_open() && visitor.stream.input().is_empty();
            if !all || holds || visitor.ending || nothing {
                break;
            }
            let mut out = Vec::new();
            let input = visitor.stream.input();
            let (used, goes_on) = match &mut visitor.talk {
                Talk::Entering(..) | Talk::Working(_) | Talk::Gone => break,
                Talk::Http(http, asked) => match http.receive(input, link.now()) {
                    Ok((used, event)) => {
                        let goes_on = event.is_some();
                        let mut next = None;
                        match event {
                            Some(http::Event::Request(request)) if request.path == GATEWAY => {
                                let (place, notice) = self.web.place(visitor.peer, &request.fields);
                                visitor.place = place;
                                if let Some(notice) = notice {
                                    (self.tell)(notice);
                                }
                                let wait = self.web.take_token(place, link.now());
                                let taken = wait.is_none();
                                let entering = enter(http, &request, wait, &mut out, bearer);
                                if taken && entering.is_none() {
                                    self.web.token_was_not_wrong(place);
                                }
                                next = entering.map(|(accept, token)| {
                                    self.gateway.enter(link.id(), token);
                                    Next::Enter(accept, place)
                                });
                            }
                            Some(http::Event::Request(request)) if request.path == VOICE => {
                                let (place, notice) = self.web.place(visitor.peer, &request.fields);
                                visitor.place = place;
                                if let Some(notice) = notice {
                                    (self.tell)(notice);
                                }
                                let now = link.now();
                                let wait = self.web.take_token(place, now);
                                let taken = wait.is_none();
                                let entering = enter(http, &request, wait, &mut out, ticket);
                                let is_none = entering.is_none();
                                let entering = entering.filter(|(_, ticket)| {
                                    self.gateway.enter_tunnel(link.id(), ticket)
                                });
                                if taken && (is_none || entering.is_some()) {
                                    self.web.token_was_not_wrong(place);
                                }
                                if !is_none && entering.is_none() {
                                    http.close_after_response();
                                    respond(http, &mut out, &Answer::unauthorized());
                                }
                                next = entering.map(|(accept, _)| Next::Voice(accept));
                            }
                            Some(http::Event::Request(request)) => {
                                let (place, notice) = self.web.place(visitor.peer, &request.fields);
                                visitor.place = place;
                                if let Some(notice) = notice {
                                    (self.tell)(notice);
                                }
                                if self.crowd.is_full() {
                                    // Somebody else may wait for the place.
                                    http.close_after_response();
                                }
                                match self.web.ask(&request, visitor.place, link.now()) {
                                    Ok(request) => {
                                        http.limit_body(request.longest_body() as u64);
                                        http.proceed(&mut out);
                                        *asked = Some(request);
                                    }
                                    Err(answer) => {
                                        // Its body is not worth reading.
                                        if request.body != http::Body::None {
                                            http.close_after_response();
                                        }
                                        respond(http, &mut out, &answer);
                                    }
                                }
                            }
                            Some(http::Event::Body(piece)) => {
                                if let Some(asked) = asked {
                                    asked.body(piece);
                                }
                            }
                            Some(http::Event::End) => {
                                if let Some(asked) = asked.take() {
                                    match self.web.begin(asked, link.now()) {
                                        Ok((ticket, step)) => {
                                            next = Some(Next::Work(ticket, Box::new(step)))
                                        }
                                        Err(answer) => respond(http, &mut out, &answer),
                                    }
                                }
                            }
                            None => {}
                        }
                        // What a client says to its voice may be there already.
                        let goes_on = goes_on && matches!(next, None | Some(Next::Voice(_)));
                        if let Some(next) = next
                            && let Talk::Http(mut http, _) =
                                mem::replace(&mut visitor.talk, Talk::Gone)
                        {
                            visitor.talk = match next {
                                Next::Enter(accept, place) => Talk::Entering(http, accept, place),
                                Next::Voice(accept) => {
                                    if accept.switch(&mut http, &mut out).is_err() {
                                        self.gateway.closed(link.id());
                                        link.abort();
                                        return;
                                    }
                                    self.crowd.strangers.remove(&link.id());
                                    // Without it, only what waits in the system is more.
                                    let _ = link.set_send_buffer(VOICE_BUFFER);
                                    let limits = Limits {
                                        message: DATAGRAM,
                                        ..Limits::default()
                                    };
                                    Talk::WebSocket(websocket::Connection::new(limits, link.now()))
                                }
                                Next::Work(ticket, step) => {
                                    // The first step is never the answer.
                                    self.go_on(link.id(), ticket, *step, &mut Reach::None);
                                    Talk::Working(http)
                                }
                            };
                        }
                        (used, goes_on)
                    }
                    Err(error) => {
                        // What came of it takes the place of another one's piece.
                        *asked = None;
                        http.refuse(&mut out, SystemTime::now(), error.status());
                        (input.len(), false)
                    }
                },
                Talk::WebSocket(websocket) => {
                    // If it was wrong, the peer was told what was.
                    let received = websocket.receive(input, link.now(), &mut out);
                    let (used, event) = received.unwrap_or_default();
                    match &event {
                        Some(websocket::Event::Binary(bytes)) => {
                            self.gateway.frame(link.id(), bytes, link.now());
                        }
                        Some(websocket::Event::Text(_)) => {
                            let code = Code::UNSUPPORTED_DATA;
                            websocket.close(&mut out, code, "", link.now());
                        }
                        Some(websocket::Event::Close { .. }) | None => {}
                    }
                    if !websocket.is_open() {
                        self.gateway.closed(link.id());
                    }
                    (used, event.is_some())
                }
            };
            visitor.stream.consume(used);
            visitor.say(&out);
            if !goes_on {
                break;
            }
        }
        self.hand_on(visitor, link);
    }

    /// What follows from how far the connection is.
    fn settle(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        let now = link.now();
        let open = !matches!(&visitor.talk, Talk::WebSocket(websocket) if !websocket.is_open());
        if visitor.until.is_none() && (visitor.ending || !open) {
            let taking = visitor.taking.map(|(_, until)| until);
            visitor.until = taking.or(Some(now + LEAVE_WITHIN));
        }
        let taking = visitor.taking.map(|(_, until)| until);
        if visitor.taken < visitor.out.len() {
            // The event loop gives up a peer that takes nothing. One that takes a little now and
            // then still leaves when it has to.
            link.pause();
            let until = visitor.until.or_else(|| self.gateway.deadline(link.id()));
            link.set_timer(until.into_iter().chain(taking).min());
            return;
        }
        if visitor.ending {
            if taking.is_some() {
                // Once it is closed, the link gives it less time.
                link.pause();
                link.set_timer(taking);
            } else {
                link.close();
                // Somebody may wait for the place, and its peer may never close its end.
                self.look_for_room(now);
            }
            return;
        }
        let (closes, deadline) = match &mut visitor.talk {
            _ if visitor.stream.deadline().is_some() => (false, visitor.stream.deadline()),
            Talk::Http(http, _) => (http.closes(), http.deadline(now)),
            Talk::Entering(http, ..) | Talk::Working(http) => (http.closes(), None),
            Talk::Gone => (true, None),
            Talk::WebSocket(websocket) => {
                let gateway = self.gateway.deadline(link.id());
                let deadline = websocket.deadline().into_iter().chain(gateway).min();
                (websocket.closes(), deadline)
            }
        };
        if visitor.stream.has_ended()
            && let Talk::Working(http) = &mut visitor.talk
        {
            http.end_of_input();
            visitor.left = true;
        }
        let ended = visitor.stream.has_ended() && !matches!(visitor.talk, Talk::Working(_));
        if closes || ended || visitor.stream.failure().is_some() {
            visitor.stream.close(&mut visitor.out);
            visitor.ending = true;
            visitor.write(link);
            self.settle(visitor, link);
        } else if matches!(visitor.talk, Talk::Entering(..)) {
            // There is an answer in any case.
            link.pause();
            link.set_timer(None);
        } else if matches!(visitor.talk, Talk::Working(_)) {
            // The same, but it is of use to know when the client goes away.
            if visitor.stream.input().len() < EARLY {
                link.resume();
            } else {
                link.pause();
            }
            link.set_timer(None);
        } else {
            if visitor.taking.is_some() && visitor.stream.input().len() >= EARLY {
                link.pause();
            } else {
                link.resume();
            }
            // As long as it takes something, it need not say anything.
            link.set_timer(taking.or(deadline));
        }
    }

    /// Has the event loop [make room](Self::make_room), if that is needed.
    fn look_for_room(&mut self, now: Instant) {
        if self.crowd.needs_room(now)
            && let Some(handle) = self.handle.get()
        {
            let _ = handle.send(News(Inner::Crowded));
        }
    }

    /// Closes the strangers that came first, so that others can still come. Whoever fills the server
    /// with connections closes their own this way, and someone who signs in needs only a moment.
    fn make_room(&mut self, connections: &mut Connections<'_, Visitor>) {
        self.crowd.is_clearing = false;
        let (mut surplus, last) = self.crowd.surplus();
        if surplus == 0 {
            return;
        }
        (self.tell)(Notice::Crowded);
        let strangers = &self.crowd.strangers;
        let mut with_requests = Vec::new();
        for &id in strangers.iter().take(strangers.len() - last) {
            // An answer may be from this very turn, and would be lost.
            let (loss, link) = if let Some((visitor, mut link)) = connections.get(id) {
                link.flush();
                (visitor.loses(&link), Some(link))
            } else if let Some(mut link) = connections.closing(id) {
                link.flush();
                let has_all = link.unsent() == 0;
                let loss = if has_all {
                    Loss::Nothing
                } else {
                    Loss::Request
                };
                (loss, Some(link))
            } else {
                // It goes in this turn.
                (Loss::Nothing, None)
            };
            match loss {
                Loss::Nothing => {
                    if let Some(mut link) = link {
                        link.abort();
                    }
                    surplus -= 1;
                    if surplus == 0 {
                        return;
                    }
                }
                Loss::Request => with_requests.push(id),
                Loss::Work => {}
            }
        }
        if with_requests.len() < surplus {
            self.crowd.rests_until = Some(Instant::now() + CLEARS_EACH);
        }
        for id in with_requests.into_iter().take(surplus) {
            if let Some((_, mut link)) = connections.get(id) {
                link.abort();
            } else if let Some(mut link) = connections.closing(id) {
                link.abort();
            }
        }
    }

    /// Whether so much waits for a client that nothing more is read from it. It counts for its
    /// address then, and has only so long to take it. A WebSocket has other limits.
    fn holds(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) -> bool {
        let waits = visitor.out.len() - visitor.taken + link.unsent();
        if visitor.taking.is_none() && waits > LONG && matches!(visitor.talk, Talk::Http(..)) {
            self.web.stay(visitor.place);
            visitor.taking = Some((visitor.place, link.now() + TAKE_WITHIN));
            link.tell_when_sent();
        }
        visitor.taking.is_some()
    }

    /// The client has what waited for it, or is gone.
    fn taken(&mut self, visitor: &mut Visitor) {
        if let Some((place, _)) = visitor.taking.take() {
            visitor.has_long_answer = false;
            self.web.leave(place);
        }
    }
}

/// What a request leads to.
enum Next {
    Enter(Accept, Place),
    Voice(Accept),
    Work(Ticket, Box<Step>),
}

fn ticket(fields: &Fields<'_>) -> Option<VoiceTicket> {
    VoiceTicket::parse(web::credentials(fields)?)
}

/// Answers a request for a WebSocket, unless it is one that brings what `find` finds.
fn enter<T>(
    http: &mut http::Connection,
    request: &Request<'_>,
    wait: Option<Duration>,
    out: &mut Vec<u8>,
    find: impl FnOnce(&Fields<'_>) -> Option<T>,
) -> Option<(Accept, T)> {
    let accept = match websocket::accept(request) {
        Ok(accept) => accept,
        Err(refusal) => {
            http.close_after_response();
            let _ = refusal.respond(http, out, SystemTime::now());
            return None;
        }
    };
    if let Some(wait) = wait {
        http.close_after_response();
        respond(http, out, &Answer::wait(wait));
        return None;
    }
    let Some(token) = find(&request.fields) else {
        http.close_after_response();
        respond(http, out, &Answer::unauthorized());
        return None;
    };
    Some((accept, token))
}

impl Service for Site {
    type Connection = Visitor;
    type Message = News;

    fn connected(&mut self, link: &mut Link<'_>, peer: SocketAddr) -> Option<Visitor> {
        let stream = match &self.tls {
            None => Stream::plain(),
            Some(config) => Stream::server(config, link.now(), HANDSHAKE_WITHIN).ok()?,
        };
        let place = Place::new(peer.ip());
        if let Err(notice) = self.crowd.enter(link.id(), place, link.now()) {
            (self.tell)(notice);
            return None;
        }
        self.look_for_room(link.now());
        let mut visitor = Visitor {
            stream,
            peer,
            talk: Talk::Http(http::Connection::new(http::Limits::default()), None),
            out: Vec::new(),
            taken: 0,
            lagging: false,
            ending: false,
            until: None,
            taking: None,
            has_long_answer: false,
            left: false,
            place,
        };
        self.settle(&mut visitor, link);
        Some(visitor)
    }

    fn input(&mut self, visitor: &mut Visitor, link: &mut Link<'_>, input: &[u8]) -> usize {
        visitor.stream.receive(input, &mut visitor.out);
        self.read(visitor, link);
        self.follow(&mut Reach::One(link.id(), visitor, link));
        input.len()
    }

    fn timer(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        let (id, now) = (link.id(), link.now());
        if visitor.stream.deadline().is_some() || visitor.until.is_some_and(|until| until <= now) {
            link.abort();
            return;
        }
        if let Some((_, until)) = visitor.taking {
            if until <= now {
                link.abort();
            } else {
                self.settle(visitor, link);
            }
            return;
        }
        let mut out = Vec::new();
        match &mut visitor.talk {
            Talk::Http(http, asked) => {
                *asked = None;
                http.time_out(&mut out, SystemTime::now());
            }
            Talk::Entering(..) | Talk::Working(_) | Talk::Gone => {}
            Talk::WebSocket(websocket) => {
                if self.gateway.deadline(id).is_some_and(|at| at <= now) {
                    self.gateway.time_out(id, now);
                } else if websocket.is_open() && link.unsent() > 0 {
                    // It may be on a slow line, and has to get this before it can answer.
                    websocket.resumed(now);
                } else {
                    websocket.time_out(&mut out, now);
                }
                if !websocket.is_open() {
                    self.gateway.closed(id);
                }
            }
        }
        visitor.say(&out);
        self.hand_on(visitor, link);
        self.gateway.retry(now);
        self.follow(&mut Reach::One(id, visitor, link));
    }

    fn room(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        if visitor.write(link) {
            if let Talk::WebSocket(websocket) = &mut visitor.talk {
                websocket.resumed(link.now());
            }
            if visitor.lagging {
                visitor.lagging = false;
                self.gateway.drained(link.id());
            }
        }
        // Input may wait that came before.
        self.read(visitor, link);
        self.follow(&mut Reach::One(link.id(), visitor, link));
    }

    fn sent(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        self.taken(visitor);
        // There may be a request that waited for this.
        self.read(visitor, link);
        self.follow(&mut Reach::One(link.id(), visitor, link));
    }

    fn message(&mut self, connections: &mut Connections<'_, Visitor>, news: News) {
        match news.0 {
            // The time of the loop's turn is not at hand, and would be the same but for a moment.
            Inner::Done(done) => self.gateway.done(done, Instant::now()),
            Inner::Ended(sessions) => self.gateway.ended(&sessions),
            Inner::Changed(user) => self.gateway.changed(user),
            Inner::AllChanged => self.gateway.all_changed(),
            Inner::Voice(news) => self.gateway.heard(news),
            Inner::TellCalls => self.gateway.tell_calls(),
            Inner::Crowded => self.make_room(connections),
            Inner::NotHashed(error) => (self.tell)(Notice::NotHashed(error)),
            Inner::Certificate(tls) => {
                if self.tls.is_some() {
                    self.tls = Some(tls);
                }
            }
            Inner::Step(id, ticket, step, database) => {
                let mut ticket = ticket;
                if database {
                    self.web.done(&mut ticket);
                }
                let visitor = connections.get(id);
                let there = visitor.is_some_and(|(visitor, _)| !visitor.left && !visitor.ending);
                // Nobody would get the tokens of a session that begins now, or what is found.
                let step = if there || !step.needs_client() {
                    step
                } else {
                    Step::Answer(self.web.left(&mut ticket, step, Instant::now()))
                };
                self.go_on(id, ticket, step, &mut Reach::All(connections));
                self.ask_database();
            }
        }
        self.follow(&mut Reach::All(connections));
    }

    fn stopping(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        if visitor.ending {
            return;
        }
        self.gateway.closed(link.id());
        if !visitor.stream.is_open() {
            link.close();
            return;
        }
        match &mut visitor.talk {
            // A request that is being done is still answered.
            Talk::Http(http, _) | Talk::Working(http) => http.end_of_input(),
            Talk::Gone => {}
            Talk::Entering(..) => {
                visitor.answer(&Answer::failed());
            }
            Talk::WebSocket(_) => visitor.close(Code::GOING_AWAY, "", link.now()),
        }
        self.hand_on(visitor, link);
        self.follow(&mut Reach::One(link.id(), visitor, link));
    }

    fn ended(&mut self, visitor: &mut Visitor, link: &mut Link<'_>) {
        match &mut visitor.talk {
            // What it asked for is still done and answered, unless only it could use that.
            Talk::Working(http) => {
                http.end_of_input();
                visitor.left = true;
            }
            // It may still be taking an answer.
            Talk::Http(http, _) if visitor.stream.is_open() => {
                http.end_of_input();
                self.settle(visitor, link);
            }
            _ => link.close(),
        }
    }

    fn closed(&mut self, id: Id, mut visitor: Visitor, _why: Closed) {
        self.taken(&mut visitor);
        self.crowd.leave(id, Place::new(visitor.peer.ip()));
        self.gateway.closed(id);
        self.follow(&mut Reach::None);
    }

    fn accept_failed(&mut self, error: &io::Error) {
        (self.tell)(Notice::NotAccepted(error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(address: &str) -> Place {
        Place::new(address.parse().expect("an address"))
    }

    /// One line can have 256 networks, or even 65,536 of them, but not all the connections.
    #[test]
    fn many_networks_of_one_line_count_together() {
        let now = Instant::now();
        let mut origins = Origins::new(800);
        let mut all = Vec::new();
        for (network, most) in [
            ("2001:db8:1:1", 100),
            ("2001:db8:1:2", 100),
            ("2001:db8:1:3", 0),
            ("2001:db8:1:ff03", 100),
            ("2001:db8:1:ee04", 100),
            ("2001:db8:1:dd05", 0),
            ("2001:db8:2:1", 100),
        ] {
            let place = place(&format!("{network}::1"));
            for _ in 0..most {
                assert!(origins.enter(place, now).is_ok(), "{network}");
                all.push(place);
            }
            let refused = origins.enter(place, now);
            assert!(
                matches!(refused, Err(Notice::CrowdedAddress(_))),
                "{network}"
            );
        }
        // Each IPv4 address is for itself.
        for last in 1..=5 {
            let place = place(&format!("192.0.2.{last}"));
            for _ in 0..100 {
                assert!(origins.enter(place, now).is_ok());
                all.push(place);
            }
            assert!(origins.enter(place, now).is_err());
        }
        for place in all {
            origins.leave(place);
        }
        assert!(origins.0.iter().all(|networks| networks.here.is_empty()));
    }

    #[test]
    fn many_networks_of_one_line_come_no_faster() {
        let now = Instant::now();
        let mut origins = Origins::new(1 << 20);
        let mut come = |now, networks: u32| {
            let from = |number: u32| place(&format!("2001:db8:1:{:x}::1", number % networks));
            (0..20_000)
                .filter(|number| origins.enter(from(*number), now).is_ok())
                .count()
        };
        assert_eq!(come(now, 256), 2 * ARRIVALS as usize);
        assert_eq!(come(now, 65_536), 2 * ARRIVALS as usize);
        // A network gets its next ones twice as fast as an address.
        let second = Duration::from_secs(1);
        let next = 2 * second.as_millis() / ARRIVES_EACH.as_millis();
        assert_eq!(come(now + second, 256) as u128, next);
    }

    #[test]
    fn there_is_always_a_place_for_the_next_one() {
        for connections in 1..100 {
            for all in 1..=connections {
                for strangers in 0..=all {
                    let (go, stay) = surplus(connections, all, strangers);
                    let what = format!("{strangers} strangers of {all}, {connections} places");
                    assert!(go == 0 || go + stay <= strangers, "{what}: {go}, {stay}");
                    let is_full = all == connections;
                    if is_full && strangers > 1 {
                        assert!(go > 0, "{what}");
                        // If one of them cannot go, any other can, but for the last.
                        assert_eq!(stay, 1, "{what}");
                    }
                    // Once they are gone, it is not done again for the next one.
                    if go > 0 && !is_full {
                        assert_eq!(
                            surplus(connections, all - go, strangers - go).0,
                            0,
                            "{what}"
                        );
                    }
                    // Nobody has to go as long as there is room.
                    if !is_full && all <= connections - connections / SHARE {
                        assert_eq!(go, 0, "{what}");
                    }
                }
            }
        }
    }
}
