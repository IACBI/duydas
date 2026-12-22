//! The server's connections (ADR 0070): TLS, HTTP and WebSocket on the event loop, with the
//! gateway behind them and the database beside them.
//!
//! So far there is one thing to ask for: `GET /v1/gateway`, which becomes a WebSocket if it
//! comes with an access token as `Authorization: Bearer`.

use std::fmt;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use duydas_net::http::{self, Fields, Request, Status};
use duydas_net::server::{self, Closed, Connections, Handle, Id, Link, Server, Service};
use duydas_net::tls::{ServerConfig, Stream};
use duydas_net::websocket::{self, Accept, Code, Limits};
use duydas_postgres::Pool;

use crate::account::{Kind, SessionId, Token};
use crate::gateway::{Act, Done, Failure, Frame, Gateway, Job};
use crate::jobs;

/// Where the gateway is.
pub const GATEWAY: &str = "/v1/gateway";

/// What the link is given at once: a page of long messages is more than it takes.
const PIECE: usize = 16 * 1024;
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(10);
/// What may wait for a client in the event loop. One that has more waiting gets no events until
/// it has taken it.
const UNSENT: usize = 256 * 1024;
/// How long a peer may take for what waits for it when its connection is to end.
const LEAVE_WITHIN: Duration = Duration::from_secs(10);

/// Something that the server's other parts tell the gateway.
pub struct News(Inner);

enum Inner {
    Done(Done<Id>),
    Ended(Vec<SessionId>),
    Changed(i64),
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
}

impl fmt::Debug for News {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Inner::Done(_) => "News(Done)",
            Inner::Ended(_) => "News(Ended)",
            Inner::Changed(_) => "News(Changed)",
        })
    }
}

/// Makes the server. Other parts reach it with [`Server::handle`].
///
/// Without `tls`, tokens and messages go over the network as they are. That is for a proxy on the
/// same machine that does TLS itself.
///
/// # Errors
///
/// The system's.
pub fn server(
    listeners: Vec<TcpListener>,
    pool: Pool,
    tls: Option<Arc<ServerConfig>>,
) -> io::Result<Server<Site>> {
    let handle = Arc::new(OnceLock::new());
    let site = Site {
        gateway: Gateway::new(),
        pool,
        tls,
        handle: Arc::clone(&handle),
    };
    let options = server::Options {
        unsent: UNSENT,
        finish_within: LEAVE_WITHIN,
        ..server::Options::default()
    };
    let server = Server::new(listeners, site, options)?;
    let _ = handle.set(server.handle());
    Ok(server)
}

/// What the server does with its connections.
pub struct Site {
    gateway: Gateway<Id>,
    pool: Pool,
    tls: Option<Arc<ServerConfig>>,
    handle: Arc<OnceLock<Handle<News>>>,
}

impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Site").finish_non_exhaustive()
    }
}

/// A client, or someone who may become one.
pub struct Visitor {
    stream: Stream,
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
}

impl fmt::Debug for Visitor {
    /// Without what waits to be sent, or was not read yet.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Visitor").finish_non_exhaustive()
    }
}

enum Talk {
    Http(http::Connection),
    /// The database is asked about the token.
    Entering(http::Connection, Accept),
    WebSocket(websocket::Connection),
}

impl Visitor {
    /// Writes for the peer. A stream that failed has nobody to write to.
    fn say(&mut self, output: &[u8]) {
        let _ = self.stream.send(output, &mut self.out);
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

    /// Answers the request for a WebSocket.
    fn answer(&mut self, status: Status, fields: &[(&str, &str)]) {
        if let Talk::Entering(http, _) = &mut self.talk {
            let mut out = Vec::new();
            http.close_after_response();
            let _ = http.respond(&mut out, SystemTime::now(), status, fields, b"");
            self.say(&out);
        }
    }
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
                visitor.answer(Status::UNAUTHORIZED, &[("WWW-Authenticate", "Bearer")]);
                self.hand_on(visitor, link);
            }),
            Act::Defer(id) => reach.with(id, |visitor, link| {
                visitor.answer(Status::SERVICE_UNAVAILABLE, &[("Retry-After", "1")]);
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
        let Talk::Entering(http, accept) = &mut visitor.talk else {
            return;
        };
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
        // What came before the stream failed still counts.
        while visitor.write(link)
            && !visitor.ending
            && (visitor.stream.is_open() || !visitor.stream.input().is_empty())
        {
            let mut out = Vec::new();
            let input = visitor.stream.input();
            let (used, goes_on) = match &mut visitor.talk {
                Talk::Entering(..) => break,
                Talk::Http(http) => match http.receive(input, link.now()) {
                    Ok((used, event)) => {
                        let entering = match event {
                            Some(http::Event::Request(request)) => ask(http, &request, &mut out),
                            _ => None,
                        };
                        // A request that was answered may have others behind it.
                        let goes_on = event.is_some() && entering.is_none();
                        if let Some((accept, token)) = entering {
                            let limits = http::Limits::default();
                            let http = std::mem::replace(http, http::Connection::new(limits));
                            visitor.talk = Talk::Entering(http, accept);
                            self.gateway.enter(link.id(), token);
                        }
                        (used, goes_on)
                    }
                    Err(error) => {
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
            visitor.until = Some(now + LEAVE_WITHIN);
        }
        if visitor.taken < visitor.out.len() {
            // The event loop gives up a peer that takes nothing. One that takes a little now and
            // then still leaves when it has to.
            link.pause();
            link.set_timer(visitor.until.or_else(|| self.gateway.deadline(link.id())));
            return;
        }
        if visitor.ending {
            link.close();
            return;
        }
        let (closes, deadline) = match &mut visitor.talk {
            _ if visitor.stream.deadline().is_some() => (false, visitor.stream.deadline()),
            Talk::Http(http) => (http.closes(), http.deadline(now)),
            Talk::Entering(http, _) => (http.closes(), None),
            Talk::WebSocket(websocket) => {
                let gateway = self.gateway.deadline(link.id());
                let deadline = websocket.deadline().into_iter().chain(gateway).min();
                (websocket.closes(), deadline)
            }
        };
        if closes || visitor.stream.has_ended() || visitor.stream.failure().is_some() {
            visitor.stream.close(&mut visitor.out);
            visitor.ending = true;
            visitor.write(link);
            self.settle(visitor, link);
        } else if matches!(visitor.talk, Talk::Entering(..)) {
            // The database answers in any case.
            link.pause();
            link.set_timer(None);
        } else {
            link.resume();
            link.set_timer(deadline);
        }
    }
}

/// Answers a request, unless it is one for the gateway that brings a token.
fn ask(
    http: &mut http::Connection,
    request: &Request<'_>,
    out: &mut Vec<u8>,
) -> Option<(Accept, Token)> {
    let now = SystemTime::now();
    if request.path != GATEWAY {
        http.close_after_response();
        let _ = http.respond(out, now, Status::NOT_FOUND, &[], b"");
        return None;
    }
    let accept = match websocket::accept(request) {
        Ok(accept) => accept,
        Err(refusal) => {
            let _ = refusal.respond(http, out, now);
            return None;
        }
    };
    let Some(token) = bearer(&request.fields) else {
        http.close_after_response();
        let fields = [("WWW-Authenticate", "Bearer")];
        let _ = http.respond(out, now, Status::UNAUTHORIZED, &fields, b"");
        return None;
    };
    Some((accept, token))
}

/// The access token of a request (RFC 6750 §2.1).
fn bearer(fields: &Fields<'_>) -> Option<Token> {
    let (scheme, token) = fields.get("authorization")?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    Token::parse(Kind::Access, token.trim_start_matches(' '))
}

impl Service for Site {
    type Connection = Visitor;
    type Message = News;

    fn connected(&mut self, link: &mut Link<'_>, _peer: SocketAddr) -> Option<Visitor> {
        let stream = match &self.tls {
            None => Stream::plain(),
            Some(config) => Stream::server(config, link.now(), HANDSHAKE_WITHIN).ok()?,
        };
        let mut visitor = Visitor {
            stream,
            talk: Talk::Http(http::Connection::new(http::Limits::default())),
            out: Vec::new(),
            taken: 0,
            lagging: false,
            ending: false,
            until: None,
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
        let mut out = Vec::new();
        match &mut visitor.talk {
            Talk::Http(http) => http.time_out(&mut out, SystemTime::now()),
            Talk::Entering(..) => {}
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

    fn message(&mut self, connections: &mut Connections<'_, Visitor>, news: News) {
        match news.0 {
            // The time of the loop's turn is not at hand, and would be the same but for a moment.
            Inner::Done(done) => self.gateway.done(done, Instant::now()),
            Inner::Ended(sessions) => self.gateway.ended(&sessions),
            Inner::Changed(user) => self.gateway.changed(user),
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
            Talk::Http(http) => http.end_of_input(),
            Talk::Entering(..) => {
                visitor.answer(Status::SERVICE_UNAVAILABLE, &[("Retry-After", "1")]);
            }
            Talk::WebSocket(_) => visitor.close(Code::GOING_AWAY, "", link.now()),
        }
        self.hand_on(visitor, link);
        self.follow(&mut Reach::One(link.id(), visitor, link));
    }

    fn closed(&mut self, id: Id, _visitor: Visitor, _why: Closed) {
        self.gateway.closed(id);
        self.follow(&mut Reach::None);
    }
}
