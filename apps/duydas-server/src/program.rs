//! The program that the operator starts (ADR 0072): it serves, and has the commands for users and
//! channels. What it writes is in English, for operators only.

use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use duydas_core::LONGEST_PASSWORD;
use duydas_core::permissions::Permissions;
use duydas_net::server::Handle;
use duydas_net::tls::ServerConfig;
use duydas_postgres::{self as postgres, Connection, Pool, missing};
use duydas_proto::requests::Act;
use duydas_sys::crypto::{sha256, wipe};
use duydas_sys::stop;
use duydas_sys::terminal::Hidden;

use crate::account;
use crate::authenticator;
use crate::ban;
use crate::invite;
use crate::keeper::{self, BeginError, Begun, Keeper};
use crate::password::{Chosen, Passwords, Stored, Typed};
use crate::record::{self, Entry};
use crate::role;
use crate::serve::{Database, News, Notice, server};
use crate::settings::{IdentityFiles, Settings, VoiceSettings};
use crate::store::{self, MIGRATIONS};
use crate::voice::{Calls, Sockets};

const HELP: &str = "\
Usage: duydas-server [--settings FILE] COMMAND

  serve                     serve until asked to stop
  user add NAME             make a user, and ask for the password
  user password NAME        set a user's password, and end all their sessions
  user drop-authenticator NAME
                            let a user sign in without a code from their authenticator app, if they
                            lost it and their recovery codes
  user list                 the users' names
  user remove NAME          take a user out of all channels, and take their roles and invites. They
                            can still sign in
  user ban NAME             the same, and end their sessions and let them sign in no more
  user unban NAME           let a banned user sign in again. They are in no channel then
  user banned               who is banned, since when, and by whom, if not by a command
  channel add NAME USER     make a channel with this user in it
  channel list              the channels' numbers, how many users each has, and their names
  channel members NUMBER    who is in a channel
  channel join NUMBER USER  take a user into a channel
  channel leave NUMBER USER take a user out of a channel
  invite add USES DAYS [NUMBER ...]
                            make an invite for so many accounts, which holds for so many days, and
                            print its code. New users are in the channels with these numbers
  invite list               the invites' numbers, for how many more accounts each is good, until
                            when, the channels, and who made it in the app, if anyone
  invite remove NUMBER      take an invite back. Whoever used it before stays
  role add NAME PERMISSION ...
                            make a role with these permissions, or none: send-messages;
                            attach-files, to send files with them; connect, to join calls; speak, to
                            be heard there; manage-messages, to delete the messages of those who may
                            do less than oneself; manage-channels, to make channels, to take users
                            into those that one is in, and those who may do less than oneself out of
                            them; create-invites, to invite into those; kick-members, to do as `user
                            remove` to those who may do less than oneself; ban-members, for `user
                            ban`, `user banned` and `user unban` in the same way; manage-roles, to
                            give roles to users who may still do less than oneself with them, and
                            to take roles from such users; and administrator, which is all of them,
                            also later ones
  role list                 how many users have each role, its permissions, and its name
  role set NAME PERMISSION ...
                            give a role these permissions, or none, in place of those it has. The
                            role \"everyone\" is that of all users
  role members NAME         who has a role
  role give NAME USER       give a user a role
  role take NAME USER       take a role from a user
  role remove NAME          remove a role, also from those who have it
  record [HOW-MANY]         what users and these commands did to others, the newest first: when,
                            who, what, to whom, and in which channel or with which role. Without a
                            number it is 100 lines at most
  restored                  after the database's files were put back from a copy: have all
                            clients load their channels anew. The server must not be running
  help                      this
  version                   the version

Settings are DUYDAS_... in the environment, or NAME=value lines in FILE. They are listed in
docs/self-hosting.md. A password is read from the terminal, or as one line from the standard input.
";

/// How many passwords may wait. One address may have 100 requests under way (ADR 0071), so these
/// are from more than one.
const PASSWORDS_WAITING: usize = 256;
/// Each password takes a processor for about 30 ms, and the rest of the server needs some too.
const MOST_PASSWORD_THREADS: usize = 4;

/// How often the server looks for what commands changed.
const LOOK_EVERY: Duration = Duration::from_secs(1);
const CLEAR_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often it looks whether the certificate was renewed.
const RENEW_EVERY: Duration = Duration::from_secs(60);
/// What comes again and again is written down only so often.
const SAY_EVERY: Duration = Duration::from_secs(60 * 60);

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Runs the program with the arguments and the environment that it was started with.
pub fn main() -> ExitCode {
    let command = match Command::parse(env::args_os().skip(1)) {
        Ok(command) => command,
        Err(why) => {
            say(&format!("{why}\n\n{HELP}"));
            return ExitCode::from(2);
        }
    };
    match command.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            say(&format!("{error}"));
            ExitCode::FAILURE
        }
    }
}

/// Writes to the log, which is the standard error. Whoever runs the program adds the time.
fn say(text: &str) {
    // There is nobody left to tell if this fails.
    let _ = writeln!(io::stderr(), "duydas-server: {}", text.trim_end());
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Serve(Option<PathBuf>),
    Change(Option<PathBuf>, Change),
}

/// What a command does in the database.
#[derive(Debug, PartialEq, Eq)]
enum Change {
    AddUser(String),
    SetPassword(String),
    DropAuthenticator(String),
    Users,
    RemoveUser(String),
    Ban(String),
    LetBack(String),
    Banned,
    Record(u32),
    AddChannel(String, String),
    Channels,
    Members(i64),
    Join(i64, String),
    Leave(i64, String),
    AddInvite {
        uses: i32,
        days: i32,
        channels: Vec<i64>,
    },
    Invites,
    RemoveInvite(i64),
    AddRole(String, Permissions),
    Roles,
    RoleMembers(String),
    SetRole(String, Permissions),
    GiveRole(String, String),
    TakeRole(String, String),
    RemoveRole(String),
    Restored,
}

impl Command {
    fn parse(words: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let mut words = words
            .map(|word| {
                word.into_string()
                    .map_err(|_| "an argument is not UTF-8".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut file = None;
        if words.first().is_some_and(|word| word == "--settings") {
            if words.len() < 2 {
                return Err("--settings needs a file".to_owned());
            }
            file = words.drain(..2).nth(1).map(PathBuf::from);
        }
        let number = |text: &str| {
            text.parse()
                .map_err(|_| format!("\"{text}\" is not a channel's number"))
        };
        let count = |text: &str| {
            text.parse()
                .map_err(|_| format!("\"{text}\" is not a number that fits here"))
        };
        let permissions = |names: &[&str]| {
            // With nothing said, someone may have wanted to see what the role has.
            match names {
                [] => return Err("say which permissions, or none".to_owned()),
                ["none"] => return Ok(Permissions::empty()),
                _ => {}
            }
            let mut all = Permissions::empty();
            for name in names {
                let one = Permissions::from_name(name);
                all.insert(one.ok_or_else(|| format!("there is no permission {name}"))?);
            }
            Ok(all)
        };
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let change = match words[..] {
            ["help" | "--help" | "-h"] => return Ok(Self::Help),
            ["version" | "--version" | "-V"] => return Ok(Self::Version),
            ["serve"] => return Ok(Self::Serve(file)),
            ["user", "add", name] => Change::AddUser(name.to_owned()),
            ["user", "password", name] => Change::SetPassword(name.to_owned()),
            ["user", "drop-authenticator", name] => Change::DropAuthenticator(name.to_owned()),
            ["user", "list"] => Change::Users,
            ["user", "remove", name] => Change::RemoveUser(name.to_owned()),
            ["user", "ban", name] => Change::Ban(name.to_owned()),
            ["user", "unban", name] => Change::LetBack(name.to_owned()),
            ["user", "banned"] => Change::Banned,
            ["record"] => Change::Record(100),
            ["record", most] => {
                let most = most
                    .parse()
                    .ok()
                    .filter(|most| (1..=100_000).contains(most));
                Change::Record(most.ok_or("record takes a number from 1 to 100000")?)
            }
            ["channel", "add", name, user] => Change::AddChannel(name.to_owned(), user.to_owned()),
            ["channel", "list"] => Change::Channels,
            ["channel", "members", channel] => Change::Members(number(channel)?),
            ["channel", "join", channel, user] => Change::Join(number(channel)?, user.to_owned()),
            ["channel", "leave", channel, user] => Change::Leave(number(channel)?, user.to_owned()),
            ["invite", "add", uses, days, ref channels @ ..] => Change::AddInvite {
                uses: count(uses)?,
                days: count(days)?,
                channels: channels
                    .iter()
                    .map(|&n| number(n))
                    .collect::<Result<_, _>>()?,
            },
            ["invite", "list"] => Change::Invites,
            ["invite", "remove", id] => {
                let id = id
                    .parse()
                    .map_err(|_| format!("\"{id}\" is not an invite's number"))?;
                Change::RemoveInvite(id)
            }
            ["role", "add", name, ref given @ ..] => {
                Change::AddRole(name.to_owned(), permissions(given)?)
            }
            ["role", "list"] => Change::Roles,
            ["role", "members", name] => Change::RoleMembers(name.to_owned()),
            ["role", "set", name, ref given @ ..] => {
                Change::SetRole(name.to_owned(), permissions(given)?)
            }
            ["role", "give", name, user] => Change::GiveRole(name.to_owned(), user.to_owned()),
            ["role", "take", name, user] => Change::TakeRole(name.to_owned(), user.to_owned()),
            ["role", "remove", name] => Change::RemoveRole(name.to_owned()),
            ["restored"] => Change::Restored,
            [] => return Err("a command is missing".to_owned()),
            _ => return Err("there is no such command".to_owned()),
        };
        Ok(Self::Change(file, change))
    }

    fn run(self) -> Result<(), Failure> {
        let (file, change) = match self {
            Self::Help => return print(HELP),
            Self::Version => {
                return print(&format!(
                    "duydas-server {} (protocol {})\n",
                    env!("CARGO_PKG_VERSION"),
                    duydas_proto::PROTOCOL_VERSION
                ));
            }
            Self::Serve(file) => (file, None),
            Self::Change(file, change) => (file, Some(change)),
        };
        let settings = Settings::read(file.as_deref(), env::vars_os())?;
        for name in &settings.unknown {
            say(&format!("there is no setting {name}, which is ignored"));
        }
        match change {
            None => serve(settings),
            Some(change) => change.make(&settings),
        }
    }
}

fn print(text: &str) -> Result<(), Failure> {
    io::stdout().write_all(text.as_bytes())?;
    Ok(())
}

/// What the command `record` says of one thing.
fn line_of(entry: &Entry) -> String {
    let what = match entry.act {
        Act::DELETED_MESSAGE => "deleted a message of",
        Act::TOOK_IN => "took into a channel",
        Act::TOOK_OUT => "took out of a channel",
        Act::GAVE_ROLE => "gave a role to",
        Act::TOOK_ROLE => "took a role from",
        Act::REMOVED => "removed",
        Act::BANNED => "banned",
        Act::LET_BACK => "let back",
        _ => "did something that this version does not know to",
    };
    let by = entry.by.as_deref().unwrap_or("-");
    let mut line = format!("{} UTC\t{by}\t{what}\t{}\t", entry.at, entry.name);
    if let Some((id, name)) = &entry.channel {
        line += &format!("{id} {name}");
    }
    if let Some(message) = entry.message {
        line += &format!(", message {message}");
    }
    line + entry.role.as_deref().unwrap_or_default() + "\n"
}

impl Change {
    fn make(self, settings: &Settings) -> Result<(), Failure> {
        let connection = &mut Connection::open(&settings.database)?;
        // It is the server that changes the tables, once no older one is running. After a backup was
        // restored no server may run before this command, so it does that itself.
        if !matches!(self, Self::Restored) && missing(connection, MIGRATIONS)? > 0 {
            return Err(
                "the tables are not up to date: start the server of this version first".into(),
            );
        }
        match self {
            Self::AddUser(name) => {
                duydas_core::check_user_name(&name)?;
                if account::user_named(connection, &name)?.is_some() {
                    return Err(format!("there is a user {name} already").into());
                }
                let password = new_password()?;
                // Typing may take longer than something on the way keeps a silent connection.
                *connection = Connection::open(&settings.database)?;
                account::create(connection, &name, &password)?;
                print(&format!("{name} can sign in now\n"))
            }
            Self::SetPassword(name) => {
                let user = named(connection, &name)?;
                let password = new_password()?;
                *connection = Connection::open(&settings.database)?;
                account::set_password(connection, user, &password)?;
                print(&format!("{name} has to sign in again everywhere\n"))
            }
            Self::DropAuthenticator(name) => {
                let user = named(connection, &name)?;
                print(if authenticator::drop_for(connection, user)? {
                    "done\n"
                } else {
                    "the user needs no code to sign in\n"
                })
            }
            Self::Users => {
                let mut text = account::user_names(connection)?.join("\n");
                if !text.is_empty() {
                    text.push('\n');
                }
                print(&text)
            }
            Self::RemoveUser(name) => {
                let user = named(connection, &name)?;
                print(if ban::remove(connection, user)? {
                    "done\n"
                } else {
                    "there was nothing to take away\n"
                })
            }
            Self::Ban(name) => {
                let user = named(connection, &name)?;
                print(if ban::ban(connection, user)? {
                    "done\n"
                } else {
                    "the user was banned already\n"
                })
            }
            Self::LetBack(name) => {
                let user = named(connection, &name)?;
                print(if ban::let_back(connection, user)? {
                    "done\n"
                } else {
                    "the user was not banned\n"
                })
            }
            Self::Banned => {
                let mut text = String::new();
                for ban in ban::list(connection)? {
                    let by = ban.by.as_deref().unwrap_or("-");
                    text += &format!("{}\t{} UTC\t{by}\n", ban.name, ban.at);
                }
                print(&text)
            }
            Self::Record(most) => {
                let mut text = String::new();
                for entry in record::list(connection, i64::MAX, most)? {
                    text += &line_of(&entry);
                }
                print(&text)
            }
            Self::AddChannel(name, user) => {
                let user = named(connection, &user)?;
                let channel = store::create_channel(connection, user, &name)?;
                print(&format!("{channel}\n"))
            }
            Self::Channels => {
                let mut text = String::new();
                for (channel, name, users) in store::all_channels(connection)? {
                    text += &format!("{channel}\t{users}\t{name}\n");
                }
                print(&text)
            }
            Self::Members(channel) => {
                let mut text = String::new();
                for name in members(connection, channel)? {
                    text += &format!("{name}\n");
                }
                print(&text)
            }
            Self::Join(channel, name) => {
                members(connection, channel)?;
                let user = named(connection, &name)?;
                print(if store::add_member(connection, channel, user)? {
                    "done\n"
                } else {
                    "the user was in the channel already\n"
                })
            }
            Self::Leave(channel, name) => {
                members(connection, channel)?;
                let user = named(connection, &name)?;
                print(if store::remove_member(connection, channel, user)? {
                    "done\n"
                } else {
                    "the user was not in the channel\n"
                })
            }
            Self::AddInvite {
                uses,
                days,
                channels,
            } => {
                let code = invite::create(connection, uses, days, &channels)?;
                print(&format!("{}\n", code.text()))
            }
            Self::Invites => {
                let mut text = String::new();
                for invite in invite::list(connection)? {
                    let channels: Vec<_> = invite.channels.iter().map(i64::to_string).collect();
                    let made_by = invite.made_by.as_deref().unwrap_or("-");
                    let not_now = if invite.holds {
                        ""
                    } else {
                        ", who may not invite now"
                    };
                    text += &format!(
                        "{}\t{}\t{} UTC\t{}\t{made_by}{not_now}\n",
                        invite.id,
                        invite.uses_left,
                        invite.until,
                        channels.join(" ")
                    );
                }
                print(&text)
            }
            Self::RemoveInvite(id) => {
                if invite::remove(connection, id)? {
                    print("done\n")
                } else {
                    Err(format!("there is no invite {id}").into())
                }
            }
            Self::AddRole(name, permissions) => {
                role::create(connection, &name, permissions)?;
                print("done\n")
            }
            Self::Roles => {
                let mut text = String::new();
                for role in role::list(connection)? {
                    let mut permissions = role.permissions.names().collect::<Vec<_>>().join(" ");
                    if permissions.is_empty() {
                        "none".clone_into(&mut permissions);
                    }
                    text += &format!("{}\t{permissions}\t{}\n", role.users, role.name);
                }
                print(&text)
            }
            Self::RoleMembers(name) => {
                let mut text = String::new();
                for user in role::members(connection, &name)? {
                    text += &format!("{user}\n");
                }
                print(&text)
            }
            Self::SetRole(name, permissions) => {
                role::set(connection, &name, permissions)?;
                print("done\n")
            }
            Self::GiveRole(name, user) => {
                let user = named(connection, &user)?;
                print(if role::give(connection, &name, user)? {
                    "done\n"
                } else {
                    "the user had the role already\n"
                })
            }
            Self::TakeRole(name, user) => {
                let user = named(connection, &user)?;
                print(if role::take(connection, &name, user)? {
                    "done\n"
                } else {
                    "the user did not have the role\n"
                })
            }
            Self::RemoveRole(name) => {
                role::remove(connection, &name)?;
                print("done\n")
            }
            Self::Restored => match keeper::rename_logs(&settings.database) {
                Ok(()) => print("done, start the server now\n"),
                Err(BeginError::NotAlone) => {
                    Err("a server is running on this database: stop it first".into())
                }
                Err(error) => Err(error.into()),
            },
        }
    }
}

fn named(connection: &mut Connection, name: &str) -> Result<i64, Failure> {
    account::user_named(connection, name)?.ok_or_else(|| format!("there is no user {name}").into())
}

fn members(connection: &mut Connection, channel: i64) -> Result<Vec<String>, Failure> {
    store::member_names(connection, channel)?
        .ok_or_else(|| format!("there is no channel {channel}").into())
}

/// Asks for a password, twice if someone types it, and hashes it.
fn new_password() -> Result<Stored, Failure> {
    let password = if io::stdin().is_terminal() {
        let first = Chosen::new(typed("Password: ")?)?;
        if !first.is(&Typed::new(typed("Again: ")?)?) {
            return Err("the two are not the same".into());
        }
        first
    } else {
        Chosen::new(line()?)?
    };
    let (tell, told) = channel();
    Passwords::new(1, 1)?.hash(password, move |stored| {
        let _ = tell.send(stored);
    })?;
    Ok(told.recv()??)
}

fn typed(prompt: &str) -> Result<String, Failure> {
    let hidden = Hidden::new().map_err(|error| {
        format!("this terminal cannot hide a password, so give it as the standard input: {error}")
    })?;
    write!(io::stderr(), "{prompt}")?;
    let line = line();
    drop(hidden);
    writeln!(io::stderr())?;
    line
}

fn line() -> Result<String, Failure> {
    // Growing would leave pieces of the password behind.
    let mut line = String::with_capacity(2 * LONGEST_PASSWORD);
    io::stdin().lock().read_line(&mut line)?;
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

fn serve(settings: Settings) -> Result<(), Failure> {
    // The first thing, as it has to come before any other thread.
    let (give_handle, handle) = channel::<Handle<News>>();
    let asked = Arc::new(AtomicBool::new(false));
    let tell_asked = Arc::clone(&asked);
    stop::on_request(move || {
        say("stopping");
        tell_asked.store(true, Ordering::Relaxed);
        // This waits if the server is still starting. If it does not start, the program ends.
        if let Ok(handle) = handle.recv() {
            handle.stop();
        }
    })?;
    let mut identity = settings.tls.clone().map(Identity::new);
    let tls = match &mut identity {
        Some(identity) => identity.renewed()?,
        None => None,
    };
    // Before the tables are changed, as the older version could not go on with them. It is opened
    // for good after that, or clients would wait for an answer all that time.
    drop(listen(&settings.listen)?);
    let voice_at = settings.voice.as_ref().map(|voice| {
        let public = voice.addresses.public.iter().map(SocketAddr::to_string);
        public.collect::<Vec<_>>().join(" and ")
    });
    // This one can stay open, as nobody is told of it yet.
    let calls = settings.voice.map(voice).transpose()?;
    let Begun { keeper, made, log } = match Keeper::begin(&settings.database, &asked) {
        Err(BeginError::Stopped) => {
            say("stopped");
            return Ok(());
        }
        begun => begun?,
    };
    if made > 0 {
        say(&format!("the tables were brought up to date, {made} steps"));
    }
    let listeners = listen(&settings.listen)?;
    let options = postgres::Options {
        connections: settings.connections,
        ..postgres::Options::default()
    };
    let (mut troubles, mut late) = (HashMap::<String, Seldom>::new(), Seldom::default());
    let pool = Pool::new(settings.database, options, move |news| match news {
        postgres::News::Failed { error, left, .. } => say(&format!(
            "cannot connect to the database, {left} other connections are open: {error}"
        )),
        postgres::News::Connected => say("connected to the database again"),
        postgres::News::Trouble { code, error, .. } => {
            // By the class of the error, so that searches that take too long hide no full disk.
            let class = code.get(..2).unwrap_or_default().to_owned();
            if troubles.entry(class).or_default().may() {
                say(&format!(
                    "the database did not do what somebody asked for. This is said at most once an \
                     hour for each kind of error: {error}"
                ));
            }
        }
        postgres::News::Late if late.may() => {
            say("there was no connection to the database in time, so some requests were refused");
        }
        _ => {}
    })?;
    let processors = thread::available_parallelism().map_or(1, usize::from);
    let threads = (processors / 2).clamp(1, MOST_PASSWORD_THREADS);
    let passwords = Passwords::new(threads, PASSWORDS_WAITING)?;
    let addresses: Result<Vec<_>, _> = listeners.iter().map(TcpListener::local_addr).collect();
    let addresses = addresses?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    let rules = settings.rules;
    let server = server(
        listeners,
        Database { pool, log },
        passwords,
        tls,
        rules,
        calls,
        notices(),
    )?;

    let handle = server.handle();
    let _ = give_handle.send(handle.clone());
    let (ended, end) = channel::<()>();
    let why = Arc::new(OnceLock::new());
    let chores = thread::Builder::new().name("keeper".to_owned());
    let tell_why = Arc::clone(&why);
    chores.spawn(move || {
        let longest = rules.room.longest;
        if let Some(reason) = look_after(keeper, identity, longest, &handle, &end) {
            let _ = tell_why.set(reason);
            handle.stop();
        }
    })?;
    for address in addresses {
        say(&format!("serving on {scheme}://{address}"));
    }
    if let Some(public) = voice_at {
        say(&format!("voice at {public}, over UDP"));
    }
    // What is being written to the database is finished when this drops the pool.
    drop(server.run()?);
    drop(ended);
    if let Some(why) = why.get() {
        return Err(format!("stopped, as {why}").into());
    }
    say("stopped");
    Ok(())
}

fn voice(settings: VoiceSettings) -> Result<Calls, Failure> {
    let sockets = Sockets::open(&settings.addresses).map_err(|(address, error)| {
        format!("cannot listen on {address} over UDP for voice: {error}")
    })?;
    Ok(Calls {
        sockets,
        most_in_call: settings.most_in_call,
        most: settings.most,
    })
}

fn listen(addresses: &[SocketAddr]) -> Result<Vec<TcpListener>, Failure> {
    let open = |address: &SocketAddr| {
        TcpListener::bind(address)
            .map_err(|error| format!("cannot listen on {address}: {error}").into())
    };
    addresses.iter().map(open).collect()
}

/// Writes down what the server wants the operator to know, but the same only now and then.
fn notices() -> impl FnMut(Notice<'_>) + Send + 'static {
    let (mut no_address, mut unknown_proxy) = (Seldom::default(), Seldom::default());
    let (mut not_accepted, mut crowded) = (Seldom::default(), Seldom::default());
    let (mut hasty, mut full) = (Seldom::default(), Seldom::default());
    let (mut not_hashed, mut busy) = (Seldom::default(), Seldom::default());
    move |notice| match notice {
        Notice::NoAddress => {
            if no_address.may() {
                say("a request came without a readable X-Forwarded-For, though \
                     DUYDAS_BEHIND_PROXY is yes. The proxy has to set it, or all clients share \
                     the limits of one address");
            }
        }
        Notice::UnknownProxy => {
            if unknown_proxy.may() {
                say(
                    "a request came with X-Forwarded-For from this machine. If there is a proxy, \
                     set DUYDAS_BEHIND_PROXY=yes, or all clients share the limits of one address",
                );
            }
        }
        Notice::CrowdedAddress(most) => {
            if crowded.may() {
                say(&format!(
                    "a connection was refused, as its address or network has {most} already, and \
                     may not have more. If all clients come through a proxy, set \
                     DUYDAS_BEHIND_PROXY=yes"
                ));
            }
        }
        Notice::HastyAddress => {
            if hasty.may() {
                say(
                    "a connection was refused, as its address or network makes new ones too fast. If all \
                     clients come through a proxy, set DUYDAS_BEHIND_PROXY=yes",
                );
            }
        }
        Notice::Crowded => {
            if full.may() {
                say(
                    "there is little room left for new connections, so the oldest ones of clients \
                     that are not signed in are closed. This may be an attack",
                );
            }
        }
        Notice::BusyDatabase => {
            if busy.may() {
                say("the database has more to do than it can, so some requests were refused");
            }
        }
        Notice::NotHashed(error) => {
            if not_hashed.may() {
                say(&format!("a password could not be looked at: {error}"));
            }
        }
        Notice::NotAccepted(error) => {
            if not_accepted.may() {
                say(&format!("a connection was not accepted: {error}"));
            }
        }
        Notice::FewClients(most) => say(&format!(
            "only {most} clients can be connected at a time, as the system limits the files that \
             this program may have open. Raise LimitNOFILE in the systemd service, or the hard limit \
             (ulimit -Hn) of whoever starts it"
        )),
    }
}

/// Lets something through at most once every [`SAY_EVERY`].
#[derive(Debug, Default)]
struct Seldom(Option<Instant>);

impl Seldom {
    fn may(&mut self) -> bool {
        let may = self.0.is_none_or(|last| last.elapsed() >= SAY_EVERY);
        if may {
            self.0 = Some(Instant::now());
        }
        may
    }
}

/// Does what is to be done now and then, until the server has stopped. Says why, if it is the
/// database that it has to stop for.
fn look_after(
    mut keeper: Keeper,
    mut identity: Option<Identity>,
    longest_file: u64,
    handle: &Handle<News>,
    end: &Receiver<()>,
) -> Option<&'static str> {
    let (mut cleared, mut renewed) = (None::<Instant>, Instant::now());
    let mut trouble = Trouble::new("what commands change is noticed again");
    let mut other = Trouble::new("no other server is running on the database");
    let mut left = Trouble::new("files of deleted messages are deleted again");
    let mut unfilled = Trouble::new("old messages are prepared for the search again");
    while end.recv_timeout(LOOK_EVERY) == Err(RecvTimeoutError::Timeout) {
        let looked = keeper.look(|user| {
            let _ = handle.send(News::changed(user));
        });
        trouble.now(looked.err().map(|error| {
            format!("cannot look for what commands changed in the database: {error}")
        }));
        if !trouble.is_there() {
            other.now((!keeper.is_alone()).then(|| {
                "the database may still have this server's old connection, or another server is \
                 running on it, and then this one will stop"
                    .to_owned()
            }));
        }
        if keeper.is_replaced() {
            return Some("another server is running on this database");
        }
        if keeper.is_restored() {
            return Some("a backup was restored in this database: start it again");
        }
        if keeper.has_missed() {
            let _ = handle.send(News::all_changed());
        }
        if !trouble.is_there() && cleared.is_none_or(|at| at.elapsed() >= CLEAR_EVERY) {
            cleared = Some(Instant::now());
            if let Err(error) = keeper.clear() {
                say(&format!(
                    "cannot clear old sessions, invites and entries of the record: {error}"
                ));
            }
        }
        if !trouble.is_there() {
            let swept = keeper.sweep(longest_file);
            left.now(swept.err().map(|error| {
                format!("cannot delete the files of deleted messages and old uploads: {error}")
            }));
            let filled = keeper.fill_in();
            unfilled.now(
                filled
                    .err()
                    .map(|error| format!("cannot prepare old messages for the search: {error}")),
            );
        }
        if let Some(identity) = &mut identity
            && renewed.elapsed() >= RENEW_EVERY
        {
            renewed = Instant::now();
            identity.renew(handle);
        }
    }
    None
}

/// Something that goes wrong for a while. It is written down when it begins or changes, and when it
/// is over.
#[derive(Debug)]
struct Trouble {
    what: Option<String>,
    over: &'static str,
}

impl Trouble {
    fn new(over: &'static str) -> Self {
        Self { what: None, over }
    }

    fn now(&mut self, what: Option<String>) {
        if self.what != what {
            say(what.as_deref().unwrap_or(self.over));
            self.what = what;
        }
    }

    fn is_there(&self) -> bool {
        self.what.is_some()
    }
}

/// The server's certificate and key, as they were read last.
struct Identity {
    files: IdentityFiles,
    /// Of both files, so that the key does not stay here.
    hash: Option<[u8; 32]>,
    trouble: Trouble,
}

impl Identity {
    fn new(files: IdentityFiles) -> Self {
        Self {
            files,
            hash: None,
            trouble: Trouble::new("the certificate's files can be used again"),
        }
    }

    /// Reads the files, and gives what is in them if that changed.
    fn renewed(&mut self) -> Result<Option<Arc<ServerConfig>>, Failure> {
        let IdentityFiles { chain, key } = &self.files;
        let certificates =
            fs::read(chain).map_err(|error| format!("{}: {error}", chain.display()))?;
        let mut secret = fs::read(key).map_err(|error| format!("{}: {error}", key.display()))?;
        let result = Self::made(self.hash, &certificates, &secret);
        wipe(&mut secret);
        let made = result
            .map_err(|error| format!("{} with {}: {error}", chain.display(), key.display()))?;
        Ok(made.map(|(hash, config)| {
            self.hash = Some(hash);
            Arc::new(config)
        }))
    }

    fn made(
        before: Option<[u8; 32]>,
        chain: &[u8],
        key: &[u8],
    ) -> Result<Option<([u8; 32], ServerConfig)>, Failure> {
        let mut hashes = [0; 64];
        hashes[..32].copy_from_slice(&sha256(chain)?);
        hashes[32..].copy_from_slice(&sha256(key)?);
        let hash = sha256(&hashes)?;
        if before == Some(hash) {
            return Ok(None);
        }
        Ok(Some((hash, ServerConfig::new(chain, key)?)))
    }

    /// Gives the server a renewed certificate. If there is something wrong with it, the server
    /// keeps the old one, and this tries again the next time: the files may be half replaced.
    fn renew(&mut self, handle: &Handle<News>) {
        let trouble = match self.renewed() {
            Ok(None) => None,
            Ok(Some(tls)) => {
                say("the certificate was renewed");
                let _ = handle.send(News::certificate(tls));
                None
            }
            Err(error) => Some(format!("cannot renew the certificate: {error}")),
        };
        self.trouble.now(trouble);
    }
}

#[cfg(test)]
mod tests;
