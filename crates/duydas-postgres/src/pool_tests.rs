use std::io;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::tests::{IN_TRANSACTION, Peer, READY, failure, message, violation, welcome};
use crate::{Config, Connection, Error, Host, Isolation, News, Options, Pool, Refused};

const SOON: Duration = Duration::from_secs(10);

/// Plays a database for any number of connections, whose places are counted from 0.
fn database(play: impl Fn(usize, &mut Peer) + Send + Sync + 'static) -> Config {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let play = Arc::new(play);
    thread::spawn(move || {
        for (place, socket) in listener.incoming().enumerate() {
            let play = Arc::clone(&play);
            thread::spawn(move || {
                let socket = socket.expect("a client");
                socket.set_nodelay(true).expect("no delay");
                let piece = usize::MAX;
                play(place, &mut Peer { socket, piece });
            });
        }
    });
    let host = Host::Tcp("127.0.0.1".to_owned(), port);
    Config::new(host, "someone", "duydas")
}

/// Lets the client in, and answers what the pool tries the connection with.
fn admit(peer: &mut Peer) {
    peer.greet();
    peer.expect("Q");
    peer.say(&[&message(b'C', b"SELECT 1\0"), READY].concat());
}

/// Answers every `batch`, until the client goes.
fn obey(peer: &mut Peer) {
    while let Some((kind, body)) = peer.next() {
        let answer = match (kind, &body[..]) {
            (b'Q', b"BEGIN ISOLATION LEVEL READ COMMITTED\0") => {
                [&message(b'C', b"BEGIN\0"), IN_TRANSACTION].concat()
            }
            (b'Q', _) => [&message(b'C', b"SET\0"), READY].concat(),
            _ => return,
        };
        peer.say(&answer);
    }
}

fn options(connections: usize) -> Options {
    Options {
        connections,
        ..Options::default()
    }
}

/// The news as text, in their order.
fn news(config: Config, options: Options) -> (Pool, Receiver<String>) {
    let (tell, told) = channel();
    let pool = Pool::new(config, options, move |news| {
        let text = match news {
            News::Failed { error, left } => format!("{left} left: {error}"),
            News::Connected => "connected".to_owned(),
            News::Trouble { code, error } => format!("trouble {code}: {error}"),
            News::Late => "late".to_owned(),
        };
        let _ = tell.send(text);
    });
    (pool.expect("threads"), told)
}

fn quiet(config: Config, options: Options) -> Pool {
    Pool::new(config, options, |_| {}).expect("threads")
}

fn set(connection: Result<&mut Connection, Refused>) -> Result<(), String> {
    let connection = connection.map_err(|refused| format!("{refused:?}"))?;
    let done = connection.batch("SET a");
    done.map_err(|error| error.to_string())
}

/// Gives a job, waits for it, and says what came of it.
fn ask(pool: &Pool) -> Result<(), String> {
    let (tell, told) = channel();
    pool.run(move |connection| tell.send(set(connection)).expect("someone"))
        .map_err(|refused| format!("{refused:?}"))?;
    told.recv_timeout(SOON).expect("an answer")
}

/// Keeps a connection busy until what it gives is dropped.
fn occupy(pool: &Pool) -> Sender<()> {
    let (let_go, wait) = channel::<()>();
    let (tell, told) = channel();
    pool.run(move |connection| {
        assert!(connection.is_ok());
        tell.send(()).expect("someone");
        let _ = wait.recv();
    })
    .expect("a place");
    told.recv_timeout(SOON).expect("it began");
    let_go
}

#[test]
fn jobs_run_side_by_side_and_begin_in_order() {
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options(2),
    );
    // Both are busy at once, so there are two.
    let (first, second) = (occupy(&pool), occupy(&pool));
    let (tell, told) = channel();
    for number in 0..100 {
        let tell = tell.clone();
        pool.run(move |connection| {
            assert_eq!(set(connection), Ok(()));
            tell.send(number).expect("someone");
        })
        .expect("a place");
    }
    assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
    // With one of them free, one comes after the other.
    drop(first);
    for number in 0..100 {
        assert_eq!(told.recv_timeout(SOON), Ok(number));
    }
    drop(second);
}

#[test]
fn a_full_queue_refuses() {
    let options = Options {
        queue: 2,
        ..options(1)
    };
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options,
    );
    let busy = occupy(&pool);
    let (tell, told) = channel();
    for _ in 0..2 {
        let tell = tell.clone();
        let job = move |connection: Result<&mut Connection, Refused>| {
            tell.send(set(connection)).expect("someone");
        };
        assert_eq!(pool.run(job), Ok(()));
    }
    let called = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&called);
    let job = move |_: Result<&mut Connection, Refused>| {
        count.fetch_add(1, Ordering::SeqCst);
    };
    assert_eq!(pool.run(job), Err(Refused::Full));
    drop(busy);
    for _ in 0..2 {
        assert_eq!(told.recv_timeout(SOON), Ok(Ok(())));
    }
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(called.load(Ordering::SeqCst), 0);
}

#[test]
fn a_job_that_waited_too_long_is_refused() {
    let options = Options {
        wait_within: Duration::from_millis(100),
        ..options(1)
    };
    let (pool, heard) = news(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options,
    );
    // It has to be connected before it is occupied within that time.
    while ask(&pool).is_err() {}
    let busy = occupy(&pool);
    heard.try_iter().for_each(drop);
    let (tell, told) = channel();
    pool.run(move |connection| tell.send(set(connection)).expect("someone"))
        .expect("a place");
    thread::sleep(Duration::from_millis(200));
    drop(busy);
    assert_eq!(told.recv_timeout(SOON), Ok(Err("Late".to_owned())));
    assert_eq!(heard.recv_timeout(SOON).as_deref(), Ok("late"));
    // The connection is as good as before.
    assert_eq!(ask(&pool), Ok(()));
}

/// Whoever gives the job may say nothing of why it failed, so the pool does.
#[test]
fn what_failed_is_told() {
    let config = database(move |_, peer| {
        admit(peer);
        for (code, constraint) in [
            ("53100", ""),
            ("23505", "roles_name_key"),
            ("23505", "roles_pkey"),
            ("22P02", ""),
            ("42601", ""),
            ("54000", ""),
            ("42P01", ""),
        ] {
            peer.expect("Q");
            peer.say(&[&violation("ERROR", code, constraint), READY].concat());
        }
        obey(peer);
    });
    let (pool, told) = news(config, options(1));
    for _ in 0..7 {
        ask(&pool).expect_err("it failed");
    }
    assert_eq!(ask(&pool), Ok(()));
    drop(pool);
    // That a name is there already is an answer like others, and some may quote somebody.
    let all: Vec<_> = told.iter().collect();
    let trouble = |(code, what)| format!("trouble {code}: the database: {what}");
    let expected = [
        ("53100", "it failed (53100)"),
        ("23505", "it failed (23505)"),
        ("22P02", "SQLSTATE 22P02"),
        ("42601", "SQLSTATE 42601"),
        ("54000", "SQLSTATE 54000"),
        ("42P01", "it failed (42P01)"),
    ];
    assert_eq!(all, expected.map(trouble));
}

/// A database that is not there refuses what waits and what comes, and is found when it is back.
#[test]
fn a_database_that_is_down_is_told_and_found_again() {
    let up = Arc::new(Mutex::new(false));
    let is_up = Arc::clone(&up);
    let config = database(move |_, peer| {
        if *is_up.lock().expect("no panic") {
            peer.greet();
            obey(peer);
        } else {
            peer.first();
            peer.say(&failure("FATAL", "57P03"));
        }
    });
    let (pool, told) = news(config, options(3));
    let down = "0 left: the database: it failed (57P03)";
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(down));
    assert_eq!(ask(&pool), Err("Down".to_owned()));
    assert_eq!(pool.run(|_| {}), Err(Refused::Down));
    // They go on trying, without telling the same again.
    let same = told.recv_timeout(Duration::from_millis(500));
    assert_eq!(same, Err(RecvTimeoutError::Timeout));
    *up.lock().expect("no panic") = true;
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok("connected"));
    assert_eq!(ask(&pool), Ok(()));
    drop([occupy(&pool), occupy(&pool), occupy(&pool)]);
    // The others were not worth telling.
    assert!(told.try_recv().is_err());
}

/// Those that rest do not wait for the end of that once one of them could connect.
#[test]
fn all_connect_once_one_could() {
    let (let_go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let up = AtomicUsize::new(0);
    let config = database(move |place, peer| {
        if place == 2 {
            let _ = wait.lock().expect("no panic").recv();
            up.store(1, Ordering::SeqCst);
        }
        if up.load(Ordering::SeqCst) == 1 {
            peer.greet();
            obey(peer);
        } else {
            peer.first();
            peer.say(&failure("FATAL", "57P03"));
        }
    });
    let pool = quiet(config, options(2));
    // One is about to connect, and the other one rests from 1.5 to 3.1 seconds.
    thread::sleep(Duration::from_millis(1800));
    let started = Instant::now();
    drop(let_go);
    while pool.run(|_| {}).is_err() {
        thread::sleep(Duration::from_millis(1));
    }
    drop([occupy(&pool), occupy(&pool)]);
    assert!(started.elapsed() < Duration::from_millis(900));
}

/// After a connection that was of use, the rests are short again, and the news begin anew.
#[test]
fn each_loss_is_a_new_beginning() {
    let config = database(|place, peer| match place {
        0..=3 | 5 => {
            peer.first();
            peer.say(&failure("FATAL", "57P03"));
        }
        4 => {
            admit(peer);
            peer.expect("Q");
            peer.say(&[&message(b'C', b"SET\0"), READY].concat());
        }
        _ => {
            peer.greet();
            obey(peer);
        }
    });
    let options = Options {
        try_after: Duration::from_millis(100),
        ..options(1)
    };
    let (pool, told) = news(config, options);
    let down = "0 left: the database: it failed (57P03)";
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(down));
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok("connected"));
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(down));
    let started = Instant::now();
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok("connected"));
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// Another connection does the job of one that was lost, and does not wait for its return.
#[test]
fn another_connection_takes_over() {
    let (close, closed) = channel::<()>();
    let closed = Mutex::new(closed);
    let config = database(move |place, peer| match place {
        0 => {
            admit(peer);
            closed.lock().expect("no panic").recv().expect("a word");
        }
        1 => {
            peer.greet();
            obey(peer);
        }
        // Nobody answers any more.
        _ => assert!({
            peer.first();
            peer.ended()
        }),
    });
    let mut config = config;
    config.connect_within = Duration::from_secs(4);
    let pool = quiet(config, options(2));
    drop([occupy(&pool), occupy(&pool)]);
    close.send(()).expect("the database");
    thread::sleep(Duration::from_millis(100));
    // One of these meets the lost connection, whichever thread is woken first.
    for _ in 0..4 {
        let started = Instant::now();
        assert_eq!(ask(&pool), Ok(()));
        assert!(started.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
    }
}

/// A job that was given back is still the first.
#[test]
fn a_loss_does_not_change_the_order() {
    let (close, closed) = channel::<()>();
    let closed = Mutex::new(closed);
    let config = database(move |place, peer| {
        admit(peer);
        if place == 0 {
            closed.lock().expect("no panic").recv().expect("a word");
        } else {
            obey(peer);
        }
    });
    let pool = quiet(config, options(1));
    let busy = occupy(&pool);
    let (tell, told) = channel();
    for number in 0..3 {
        let tell = tell.clone();
        pool.run(move |connection| {
            assert_eq!(set(connection), Ok(()));
            tell.send(number).expect("someone");
        })
        .expect("a place");
    }
    close.send(()).expect("the database");
    thread::sleep(Duration::from_millis(100));
    drop(busy);
    for number in 0..3 {
        assert_eq!(told.recv_timeout(SOON), Ok(number));
    }
}

#[test]
fn there_is_always_one_connection_and_one_place() {
    let options = Options {
        queue: 0,
        ..options(0)
    };
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options,
    );
    assert_eq!(ask(&pool), Ok(()));
}

/// What waits when the database turns out to be gone is refused as well.
#[test]
fn waiting_jobs_are_refused_once_it_is_down() {
    let (let_go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let config = database(move |_, peer| {
        peer.first();
        let _ = wait.lock().expect("no panic").recv();
        peer.say(&failure("FATAL", "57P03"));
    });
    let pool = quiet(config, options(1));
    let (tell, told) = channel();
    pool.run(move |connection| tell.send(set(connection)).expect("someone"))
        .expect("nobody knows yet");
    drop(let_go);
    assert_eq!(told.recv_timeout(SOON), Ok(Err("Down".to_owned())));
}

/// While one try fails, another one may be about to work.
#[test]
fn one_failure_is_not_the_end() {
    let config = database(|place, peer| {
        peer.first();
        if place == 0 {
            peer.say(&failure("FATAL", "57P01"));
            return;
        }
        thread::sleep(Duration::from_millis(300));
        peer.say(&welcome());
        obey(peer);
    });
    let (pool, told) = news(config, options(2));
    let short = "0 left: the database: it failed (57P01)";
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(short));
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok("connected"));
}

/// One connection fewer than asked for is told, and the others go on.
#[test]
fn too_many_connections_are_told_once() {
    let config = database(|place, peer| {
        if place == 0 {
            peer.greet();
            obey(peer);
        } else {
            thread::sleep(Duration::from_millis(100));
            peer.first();
            peer.say(&failure("FATAL", "53300"));
        }
    });
    let (pool, told) = news(config, options(2));
    let short = "1 left: the database: it failed (53300)";
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(short));
    for _ in 0..10 {
        assert_eq!(ask(&pool), Ok(()));
    }
    let same = told.recv_timeout(Duration::from_millis(500));
    assert_eq!(same, Err(RecvTimeoutError::Timeout));
}

/// A connection that the database closed while nobody used it is not given to a job.
#[test]
fn a_lost_connection_is_replaced_before_a_job_gets_it() {
    let (close, closed) = channel::<()>();
    let closed = Mutex::new(closed);
    let config = database(move |place, peer| {
        admit(peer);
        if place == 0 {
            peer.expect("Q");
            peer.say(&[&message(b'C', b"SET\0"), READY].concat());
            closed.lock().expect("no panic").recv().expect("a word");
        } else {
            obey(peer);
        }
    });
    let (pool, told) = news(config, options(1));
    assert_eq!(ask(&pool), Ok(()));
    close.send(()).expect("the database");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(ask(&pool), Ok(()));
    // Nobody noticed, so there is nothing to tell.
    let nothing = told.recv_timeout(Duration::from_millis(100));
    assert_eq!(nothing, Err(RecvTimeoutError::Timeout));
}

/// The next job never sees what one left behind.
#[test]
fn a_connection_that_a_job_spoiled_is_replaced() {
    let places = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&places);
    let config = database(move |_, peer| {
        count.fetch_add(1, Ordering::SeqCst);
        peer.greet();
        obey(peer);
    });
    let pool = quiet(config, options(1));
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(places.load(Ordering::SeqCst), 1);
    // One that forgets its transaction, and one that panics.
    pool.run(|connection| {
        let connection = connection.expect("a connection");
        let begun = connection.begin(Isolation::ReadCommitted);
        std::mem::forget(begun.expect("a transaction"));
    })
    .expect("a place");
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(places.load(Ordering::SeqCst), 2);
    pool.run(|_| panic!("on purpose")).expect("a place");
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(places.load(Ordering::SeqCst), 3);
}

/// One that lets clients in and closes the connection then is as good as none.
#[test]
fn a_database_of_no_use_is_down() {
    let places = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&places);
    let config = database(move |_, peer| {
        count.fetch_add(1, Ordering::SeqCst);
        peer.greet();
        peer.expect("Q");
    });
    let (pool, told) = news(config, options(1));
    let text = told.recv_timeout(SOON).expect("the news");
    assert!(text.starts_with("0 left: "), "{text}");
    assert_eq!(ask(&pool), Err("Down".to_owned()));
    // It is not tried in a loop without a pause, but after 0, 0.1, 0.3 and 0.7 seconds.
    thread::sleep(Duration::from_secs(1));
    let places = places.load(Ordering::SeqCst);
    assert!((2..=4).contains(&places), "{places}");
}

/// A thread that failed just after another one could connect does not rest for long.
#[test]
fn a_return_during_a_try_is_noticed() {
    let (tell, both) = channel();
    let (tell, both) = (Mutex::new(tell), Mutex::new(both));
    let config = database(move |place, peer| {
        // The two fail four times each, and would rest for 1.6 seconds after the fifth. Those
        // tries are under way at once.
        if place == 8 {
            let _ = both.lock().expect("no panic").recv();
        } else if place == 9 {
            tell.lock().expect("no panic").send(()).expect("the other");
            thread::sleep(Duration::from_millis(200));
        }
        if place < 8 || place == 9 {
            peer.first();
            peer.say(&failure("FATAL", "57P03"));
        } else {
            peer.greet();
            obey(peer);
        }
    });
    let (pool, told) = news(config, options(2));
    let down = "0 left: the database: it failed (57P03)";
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok(down));
    assert_eq!(told.recv_timeout(SOON).as_deref(), Ok("connected"));
    let started = Instant::now();
    drop([occupy(&pool), occupy(&pool)]);
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// Without a pause, an idle pool would keep the database busy.
#[test]
fn an_unused_connection_is_not_tried_all_the_time() {
    let tries = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&tries);
    let config = database(move |_, peer| {
        peer.greet();
        while let Some((b'Q', _)) = peer.next() {
            count.fetch_add(1, Ordering::SeqCst);
            peer.say(&[&message(b'C', b"SELECT 1\0"), READY].concat());
        }
    });
    let options = Options {
        try_after: Duration::ZERO,
        ..options(1)
    };
    let _pool = quiet(config, options);
    thread::sleep(Duration::from_secs(1));
    let tries = tries.load(Ordering::SeqCst);
    assert!((2..=11).contains(&tries), "{tries}");
}

/// "Never" is a time as well.
#[test]
fn the_longest_times_are_fine() {
    let options = Options {
        wait_within: Duration::MAX,
        try_after: Duration::MAX,
        ..options(1)
    };
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options,
    );
    assert_eq!(ask(&pool), Ok(()));
    assert_eq!(ask(&pool), Ok(()));
}

/// An unused connection is tried, so that a silent loss is not left for a job to find.
#[test]
fn an_unused_connection_is_tried() {
    let (tell, told) = channel();
    let tell = Mutex::new(tell);
    let config = database(move |_, peer| {
        admit(peer);
        peer.expect("Q");
        let _ = tell.lock().expect("no panic").send(());
    });
    let options = Options {
        try_after: Duration::from_millis(100),
        ..options(1)
    };
    let _pool = quiet(config, options);
    assert_eq!(told.recv_timeout(SOON), Ok(()));
}

#[test]
fn dropping_it_waits_for_what_runs_and_refuses_the_rest() {
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options(1),
    );
    let (tell, told) = channel();
    let (began, begun) = channel();
    let first = tell.clone();
    pool.run(move |connection| {
        began.send(()).expect("someone");
        thread::sleep(Duration::from_millis(200));
        first.send(set(connection)).expect("someone");
    })
    .expect("a place");
    begun.recv_timeout(SOON).expect("it began");
    pool.run(move |connection| tell.send(set(connection)).expect("someone"))
        .expect("a place");
    drop(pool);
    // Both had their answer before the drop was over.
    let answers: Vec<_> = told.try_iter().collect();
    assert_eq!(answers, [Err("Closed".to_owned()), Ok(())]);
}

#[test]
fn dropping_it_does_not_wait_for_idle_connections() {
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options(4),
    );
    assert_eq!(ask(&pool), Ok(()));
    let started = Instant::now();
    drop(pool);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A thread that rests between two tries does not keep the drop waiting.
#[test]
fn dropping_it_does_not_wait_for_a_rest() {
    let config = database(|_, peer| {
        peer.first();
        peer.say(&failure("FATAL", "57P03"));
    });
    let pool = quiet(config, options(2));
    // By now they rest for 1.6 seconds.
    thread::sleep(Duration::from_millis(1800));
    let started = Instant::now();
    drop(pool);
    assert!(started.elapsed() < Duration::from_millis(500));
}

/// The last reference may be a job's own, and a thread cannot wait for itself.
#[test]
fn a_job_may_drop_the_pool() {
    let pool = quiet(
        database(|_, peer| {
            peer.greet();
            obey(peer);
        }),
        options(2),
    );
    let pool = Arc::new(pool);
    let (tell, told) = channel();
    let (let_go, wait) = channel::<()>();
    let own = Arc::clone(&pool);
    pool.run(move |connection| {
        let _ = wait.recv();
        drop(own);
        tell.send(set(connection)).expect("someone");
    })
    .expect("a place");
    drop(pool);
    drop(let_go);
    assert_eq!(told.recv_timeout(SOON), Ok(Ok(())));
}

/// A job may drop it when it is refused, too, while the other threads fail to connect.
#[test]
fn a_refused_job_may_drop_the_pool() {
    let (let_go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let config = database(move |_, peer| {
        peer.first();
        let _ = wait.lock().expect("no panic").recv();
        peer.say(&failure("FATAL", "57P03"));
    });
    let pool = Arc::new(quiet(config, options(3)));
    let (tell, told) = channel();
    let own = Arc::clone(&pool);
    pool.run(move |connection| {
        let refused = connection.map(|_| ());
        // By then, the others have failed again.
        thread::sleep(Duration::from_millis(500));
        drop(own);
        tell.send(refused).expect("someone");
    })
    .expect("nobody knows yet");
    drop(pool);
    drop(let_go);
    assert_eq!(told.recv_timeout(SOON), Ok(Err(Refused::Down)));
}

/// What the caller is told is an error like any other.
#[test]
fn errors_can_be_told() {
    let error: Box<dyn std::error::Error + Send + Sync> = Box::new(Refused::Late);
    assert!(!error.to_string().is_empty());
    let lost = Error::Lost(io::ErrorKind::ConnectionReset.into());
    let news = News::Failed {
        error: &lost,
        left: 3,
    };
    assert!(format!("{news:?}").contains("left: 3"));
}
