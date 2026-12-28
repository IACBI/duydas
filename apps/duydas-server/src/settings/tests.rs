use super::*;

/// What every database over TCP needs.
const PASSWORD: (&str, &str) = (DATABASE_PASSWORD, "geheim");

fn read_with(file: Option<&Path>, environment: &[(&str, &str)]) -> Result<Settings, SettingsError> {
    let environment = environment
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
    Settings::read(file, environment)
}

fn taken(environment: &[(&str, &str)]) -> Settings {
    let mut all = vec![PASSWORD];
    all.extend(environment);
    read_with(None, &all).expect("settings")
}

fn refused(environment: &[(&str, &str)]) -> String {
    let mut all = vec![PASSWORD];
    all.extend(environment);
    let error = read_with(None, &all).expect_err("no settings").to_string();
    assert!(!error.contains(PASSWORD.1), "{error}");
    error
}

struct File(PathBuf);

impl File {
    fn new(name: &str, text: &str) -> Self {
        let name = format!("duydas-settings-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, text).expect("written");
        Self(path)
    }

    fn name(&self) -> &str {
        self.0.to_str().expect("UTF-8")
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn little_has_to_be_set() {
    let settings = taken(&[]);
    assert_eq!(settings.listen, ["127.0.0.1:8080".parse().expect("one")]);
    assert_eq!(settings.tls, None);
    assert_eq!(settings.rules, Rules::default());
    assert!(!settings.rules.sign_up && !settings.rules.behind_proxy);
    let room = settings.rules.room;
    assert_eq!((room.longest, room.all), (25 << 20, 10 << 30));
    assert_eq!(settings.voice, None);
    assert_eq!(settings.connections, 20);
    let database = settings.database;
    assert_eq!(database.host, Host::Tcp("localhost".to_owned(), 5432));
    assert_eq!((&*database.user, &*database.database), ("duydas", "duydas"));
    assert!(database.password.is_some() && database.tls.is_none());
}

#[test]
fn all_can_be_set() {
    let settings = taken(&[
        (LISTEN, "0.0.0.0:443, [::]:443"),
        (TLS_CERTIFICATE, "chain.pem"),
        (TLS_KEY, "key.pem"),
        (SIGN_UP, "yes"),
        (BEHIND_PROXY, "yes"),
        (LARGEST_FILE, "7"),
        (ALL_FILES, "100000000"),
        (VOICE_ADDRESS, "203.0.113.7:3478,[2001:db8::7]:3479"),
        (VOICE_LISTEN, "10.0.0.2:4000, [::]:4001"),
        (VOICE_MOST, "1000"),
        (DATABASE_HOST, "db.example"),
        (DATABASE_PORT, "5433"),
        (DATABASE_NAME, "sohbet"),
        (DATABASE_USER, "sunucu"),
        (DATABASE_TLS, "no"),
        (DATABASE_CONNECTIONS, "18"),
    ]);
    let listen: Vec<String> = settings.listen.iter().map(ToString::to_string).collect();
    assert_eq!(listen, ["0.0.0.0:443", "[::]:443"]);
    let files = IdentityFiles {
        chain: "chain.pem".into(),
        key: "key.pem".into(),
    };
    assert_eq!(settings.tls, Some(files));
    assert!(settings.rules.sign_up && settings.rules.behind_proxy);
    let room = settings.rules.room;
    assert_eq!((room.longest, room.all), (7 << 20, 100_000_000 << 20));
    let addresses = |both: [&str; 2]| both.map(|it| it.parse().expect("one")).to_vec();
    let voice = VoiceSettings {
        addresses: Addresses {
            public: addresses(["203.0.113.7:3478", "[2001:db8::7]:3479"]),
            local: Some(addresses(["10.0.0.2:4000", "[::]:4001"])),
        },
        most_in_call: 25,
        most: 1000,
    };
    assert_eq!(settings.voice, Some(voice));
    assert_eq!(settings.connections, 18);
    let database = settings.database;
    assert_eq!(database.host, Host::Tcp("db.example".to_owned(), 5433));
    assert_eq!((&*database.user, &*database.database), ("sunucu", "sohbet"));
}

#[test]
fn nobody_from_elsewhere_comes_in_without_tls() {
    for open in [
        "0.0.0.0:80",
        "[::]:80",
        "192.0.2.1:80",
        "127.0.0.1:80,[::]:80",
    ] {
        assert!(
            refused(&[(LISTEN, open)]).contains("reached from elsewhere"),
            "{open}"
        );
        let tls = [(TLS_CERTIFICATE, "c"), (TLS_KEY, "k")];
        taken(&[(LISTEN, open), tls[0], tls[1]]);
        taken(&[(LISTEN, open), (BEHIND_PROXY, "yes")]);
    }
    taken(&[(LISTEN, "127.0.0.1:80,[::1]:80,[::ffff:127.0.0.1]:81")]);
}

#[test]
fn a_database_elsewhere_has_tls_unless_someone_says_no() {
    let with_tls = |environment: &[_]| taken(environment).database.tls.is_some();
    for here in ["localhost", "127.0.0.1", "::1"] {
        assert!(!with_tls(&[(DATABASE_HOST, here)]), "{here}");
    }
    assert!(with_tls(&[(DATABASE_HOST, "db.example")]));
    assert!(with_tls(&[(DATABASE_TLS, "yes")]));
    assert!(!with_tls(&[
        (DATABASE_HOST, "db.example"),
        (DATABASE_TLS, "no")
    ]));
    let both = [(DATABASE_TLS, "no"), (DATABASE_AUTHORITY, "a.pem")];
    assert!(refused(&both).contains("is for DUYDAS_DATABASE_TLS=yes"));
    assert!(refused(&[(DATABASE_AUTHORITY, "no such file")]).contains("no such file"));
}

#[test]
fn what_makes_no_sense_is_refused() {
    for (name, value) in [
        (LISTEN, "8080"),
        (LISTEN, "localhost:8080"),
        (LISTEN, "127.0.0.1:1,"),
        (TLS_CERTIFICATE, "c"),
        (TLS_KEY, "k"),
        (SIGN_UP, "true"),
        (BEHIND_PROXY, "Yes"),
        (DATABASE_TLS, "1"),
        (DATABASE_PORT, "0"),
        (DATABASE_PORT, "65536"),
        (DATABASE_CONNECTIONS, "17"),
        (DATABASE_CONNECTIONS, "1001"),
        (DATABASE_CONNECTIONS, "many"),
    ] {
        assert!(refused(&[(name, value)]).contains(name), "{name}={value}");
    }
}

#[test]
fn voice_needs_an_address_that_clients_can_reach() {
    let voice = taken(&[(VOICE_ADDRESS, "[2001:db8::7]:1,203.0.113.7:2")]);
    let voice = voice.voice.expect("voice");
    assert_eq!((voice.most_in_call, voice.most), (25, 100));
    assert_eq!(voice.addresses.local, None);
    for (address, why) in [
        ("203.0.113.7", "such as 203.0.113.7:3478"),
        ("chat.example.org:3478", "A name is none"),
        ("203.0.113.7:0", "cannot send to"),
        ("0.0.0.0:3478", "cannot send to"),
        ("[::]:3478", "cannot send to"),
        ("224.0.0.1:3478", "cannot send to"),
        ("255.255.255.255:3478", "cannot send to"),
        ("169.254.1.2:3478", "cannot send to"),
        ("[fe80::7]:3478", "cannot send to"),
        ("[::ffff:203.0.113.7]:3478", "write it as IPv4"),
        ("203.0.113.7:3478,203.0.113.8:3478", "one of IPv6"),
        ("203.0.113.7:1,[2001:db8::7]:1,203.0.113.8:1", "one of IPv6"),
    ] {
        let error = refused(&[(VOICE_ADDRESS, address)]);
        assert!(
            error.contains(VOICE_ADDRESS) && error.contains(why),
            "{error}"
        );
    }
    for local in [
        "[::]:3478",
        "0.0.0.0:1,0.0.0.0:2",
        "3478",
        "0.0.0.0:0",
        "224.0.0.1:3478",
    ] {
        let error = refused(&[(VOICE_ADDRESS, "203.0.113.7:3478"), (VOICE_LISTEN, local)]);
        assert!(error.contains(VOICE_LISTEN), "{error}");
    }
    let mapped = (VOICE_LISTEN, "[::ffff:10.0.0.2]:3478");
    let error = refused(&[(VOICE_ADDRESS, "[2001:db8::7]:3478"), mapped]);
    assert!(error.contains(VOICE_LISTEN), "{error}");
    let few = taken(&[(VOICE_ADDRESS, "203.0.113.7:3478"), (VOICE_MOST, "5")]);
    assert_eq!(few.voice.expect("voice").most_in_call, 5);
    for (name, value) in [(VOICE_LISTEN, "0.0.0.0:3478"), (VOICE_MOST, "5")] {
        let error = refused(&[(name, value)]);
        assert!(error.contains("needs DUYDAS_VOICE_ADDRESS"), "{error}");
    }
    for most in ["0", "1001", "all"] {
        let error = refused(&[(VOICE_ADDRESS, "203.0.113.7:3478"), (VOICE_MOST, most)]);
        assert!(error.contains(VOICE_MOST), "{error}");
    }
}

#[test]
fn a_name_that_is_no_setting_is_told() {
    let settings = taken(&[("DUYDAS_SIGNUP", "yes"), ("PATH", "/bin"), (SIGN_UP, "")]);
    assert_eq!(settings.unknown, ["DUYDAS_SIGNUP"]);
    assert!(!settings.rules.sign_up);
}

#[test]
fn the_password_is_there_once() {
    let error = read_with(None, &[]).expect_err("none").to_string();
    assert!(error.contains(DATABASE_PASSWORD_FILE), "{error}");
    let file = File::new("password", "geheim\r\n");
    let settings = read_with(None, &[(DATABASE_PASSWORD_FILE, file.name())]);
    let password = settings.expect("settings").database.password;
    assert!(password.is_some());
    assert!(refused(&[(DATABASE_PASSWORD_FILE, file.name())]).contains("both"));
    for bad in ["", "\n", "geheim\n\n", "geheim\nzwei\n"] {
        let file = File::new("bad", bad);
        let error = read_with(None, &[(DATABASE_PASSWORD_FILE, file.name())]);
        let error = error.expect_err("no password").to_string();
        assert!(
            error.contains("one line") && !error.contains("geheim"),
            "{error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_socket_needs_no_password() {
    let settings = read_with(None, &[(DATABASE_HOST, "/run/postgresql")]).expect("settings");
    let path = "/run/postgresql/.s.PGSQL.5432";
    assert_eq!(settings.database.host, Host::Unix(path.into()));
    assert!(settings.database.tls.is_none());
    assert!(refused(&[(DATABASE_HOST, "/run"), (DATABASE_TLS, "yes")]).contains("socket"));
}

#[test]
fn a_file_has_settings_too() {
    let text = "# The server\n\n DUYDAS_LISTEN = 127.0.0.1:1 \r\nDUYDAS_DATABASE_NAME=a=b\n\
         DUYDAS_DATABASE_PASSWORD=geheim\nDUYDAS_SIGN_UP=\n";
    let file = File::new("file", text);
    let settings = read_with(Some(&file.0), &[]).expect("settings");
    assert_eq!(settings.listen, ["127.0.0.1:1".parse().expect("one")]);
    assert_eq!(settings.database.database, "a=b");
    let over = [(LISTEN, "127.0.0.1:2"), (DATABASE_NAME, "")];
    let settings = read_with(Some(&file.0), &over).expect("settings");
    assert_eq!(settings.listen, ["127.0.0.1:2".parse().expect("one")]);
    assert_eq!(settings.database.database, "a=b");
}

/// Also if the password comes in another way than the file says.
#[test]
fn the_environment_comes_first() {
    let secret = File::new("secret", "geheim\n");
    let line = format!("{DATABASE_PASSWORD_FILE}=/nowhere/to/be/found");
    for (text, over) in [
        (line.as_str(), PASSWORD),
        (line.as_str(), (DATABASE_PASSWORD_FILE, secret.name())),
        (
            "DUYDAS_DATABASE_PASSWORD=x",
            (DATABASE_PASSWORD_FILE, secret.name()),
        ),
    ] {
        let file = File::new("first", text);
        let settings = read_with(Some(&file.0), &[over]).expect("settings");
        assert!(settings.database.password.is_some());
        let both = [PASSWORD, (DATABASE_PASSWORD_FILE, secret.name())];
        let error = read_with(Some(&file.0), &both).expect_err("both");
        assert!(error.to_string().contains("both"));
    }
}

#[test]
fn a_file_with_a_mistake_is_refused() {
    for (text, why) in [
        (
            "DUYDAS_SIGN_UP=no\ngeheim",
            "line 2: there is no NAME=value",
        ),
        ("DUYDAS_SIGNUP=geheim", "line 1: there is no such setting"),
        ("DUYDAS_DATABASE_PASSWORD=\"geheim\"", "without quotes"),
        ("DUYDAS_DATABASE_USER='geheim'", "without quotes"),
        (
            "DUYDAS_DATABASE_NAME=a\nDUYDAS_DATABASE_NAME=geheim",
            "twice",
        ),
    ] {
        let file = File::new("mistake", text);
        let error = read_with(Some(&file.0), &[]).expect_err(text).to_string();
        assert!(error.contains(why) && !error.contains("geheim"), "{error}");
    }
    let error = read_with(Some(Path::new("no such file")), &[]).expect_err("no file");
    assert!(error.to_string().contains("no such file"));
}

#[test]
fn files_have_sizes_that_make_sense() {
    let none = taken(&[(LARGEST_FILE, "0")]).rules.room;
    assert_eq!((none.longest, none.all), (0, Room::default().all));
    for (name, wrong) in [
        (LARGEST_FILE, "10001"),
        (LARGEST_FILE, "-1"),
        (LARGEST_FILE, "25 MB"),
        (ALL_FILES, "100000001"),
    ] {
        assert!(refused(&[(name, wrong)]).contains(name), "{wrong}");
    }
}
