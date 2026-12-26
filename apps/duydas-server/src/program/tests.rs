use super::*;

fn parsed(words: &str) -> Result<Command, String> {
    Command::parse(words.split_whitespace().map(OsString::from))
}

fn change(words: &str) -> Change {
    match parsed(words) {
        Ok(Command::Change(None, change)) => change,
        other => panic!("{words}: {other:?}"),
    }
}

#[test]
fn invites_are_understood() {
    let add = |uses, days, channels: &[i64]| Change::AddInvite {
        uses,
        days,
        channels: channels.to_vec(),
    };
    assert_eq!(change("invite add 1 7"), add(1, 7, &[]));
    assert_eq!(change("invite add 20 30 4 5"), add(20, 30, &[4, 5]));
    assert_eq!(change("invite list"), Change::Invites);
    assert_eq!(change("invite remove 3"), Change::RemoveInvite(3));
    for wrong in [
        "invite",
        "invite add",
        "invite add 1",
        "invite add x 7",
        "invite add 1 99999999999",
        "invite add 1 7 genel",
        "invite remove x",
        "invite list 1",
    ] {
        assert!(parsed(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn roles_are_understood() {
    let write = Permissions::SEND_MESSAGES;
    let name = || "Çay ekibi".to_owned();
    let words = |words: &[&str]| Command::parse(words.iter().map(OsString::from));
    let role = |rest: &[&str]| match words(&[&["role"], rest].concat()) {
        Ok(Command::Change(None, change)) => change,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        role(&["add", "Çay ekibi", "none"]),
        Change::AddRole(name(), Permissions::empty())
    );
    assert_eq!(
        role(&["add", "Çay ekibi", "send-messages", "administrator"]),
        Change::AddRole(name(), write | Permissions::ADMINISTRATOR)
    );
    assert_eq!(
        role(&["set", "Çay ekibi", "send-messages"]),
        Change::SetRole(name(), write)
    );
    assert_eq!(role(&["list"]), Change::Roles);
    let ada = || "ada".to_owned();
    assert_eq!(
        role(&["give", "Çay ekibi", "ada"]),
        Change::GiveRole(name(), ada())
    );
    assert_eq!(
        role(&["take", "Çay ekibi", "ada"]),
        Change::TakeRole(name(), ada())
    );
    assert_eq!(role(&["remove", "Çay ekibi"]), Change::RemoveRole(name()));
    for wrong in [
        &["role"][..],
        &["role", "add"],
        &["role", "add", "a"],
        &["role", "add", "a", "write"],
        &["role", "add", "a", "none", "send-messages"],
        &["role", "set"],
        &["role", "set", "everyone"],
        &["role", "give", "a"],
        &["role", "remove", "a", "b"],
    ] {
        assert!(words(wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn commands_are_understood() {
    let ada = || "ada".to_owned();
    assert_eq!(parsed("help"), Ok(Command::Help));
    assert_eq!(parsed("--version"), Ok(Command::Version));
    assert_eq!(parsed("serve"), Ok(Command::Serve(None)));
    let file = Some("a.conf".into());
    assert_eq!(parsed("--settings a.conf serve"), Ok(Command::Serve(file)));
    assert_eq!(change("user add ada"), Change::AddUser(ada()));
    assert_eq!(change("user password ada"), Change::SetPassword(ada()));
    assert_eq!(change("user list"), Change::Users);
    let genel = Change::AddChannel("genel".to_owned(), ada());
    assert_eq!(change("channel add genel ada"), genel);
    assert_eq!(change("channel list"), Change::Channels);
    assert_eq!(change("channel members 7"), Change::Members(7));
    assert_eq!(change("channel join 7 ada"), Change::Join(7, ada()));
    assert_eq!(change("channel leave 7 ada"), Change::Leave(7, ada()));
}

#[test]
fn other_commands_are_refused() {
    for words in [
        "",
        "--settings",
        "--settings a.conf",
        "serve now",
        "serve --settings a.conf",
        "user",
        "user add",
        "user add ada lovelace",
        "channel join genel ada",
        "channel leave 1",
    ] {
        assert!(parsed(words).is_err(), "{words}");
    }
}

#[test]
fn the_same_is_said_seldom() {
    let mut seldom = Seldom::default();
    assert!(seldom.may());
    assert!(!seldom.may());
    seldom.0 = Instant::now().checked_sub(SAY_EVERY);
    assert!(seldom.0.is_none() || seldom.may());
}

/// A renewed certificate is noticed once, and one that is half there is no harm.
#[test]
fn a_renewed_certificate_is_noticed() {
    use duydas_sys::crypto::issue::{Request, issue};
    let folder = env::temp_dir().join(format!("duydas-identity-{}", std::process::id()));
    fs::create_dir_all(&folder).expect("a folder");
    let files = IdentityFiles {
        chain: folder.join("chain.pem"),
        key: folder.join("key.pem"),
    };
    let write = |chain: &str, key: &str| {
        fs::write(&files.chain, chain).expect("written");
        fs::write(&files.key, key).expect("written");
    };
    let made = || issue(&Request::default(), None).expect("a certificate");
    let (first, second) = (made(), made());
    let mut identity = Identity::new(files.clone());
    assert!(identity.renewed().is_err(), "there are no files");
    write(&first.certificate, &first.key);
    assert!(matches!(identity.renewed(), Ok(Some(_))));
    assert!(matches!(identity.renewed(), Ok(None)));
    write(&second.certificate, &first.key);
    assert!(identity.renewed().is_err(), "not its key");
    write(&second.certificate, &second.key);
    assert!(matches!(identity.renewed(), Ok(Some(_))));
    assert!(matches!(identity.renewed(), Ok(None)));
    fs::remove_dir_all(&folder).expect("removed");
}
