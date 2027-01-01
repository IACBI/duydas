use duydas_proto::requests::Role;

use super::*;

const NEW: Page = Page::RoleForm(None);

fn role(id: u64, name: &str, permissions: Permissions, users: u64) -> Role {
    Role {
        id,
        name: name.to_owned(),
        permissions: permissions.bits(),
        is_everyone: name == "everyone",
        users,
    }
}

/// One that everyone has, two that an administrator can change, and one of administrators.
fn all() -> Managed {
    let newer = Permissions::from_bits_retain(1 << 40);
    Managed::Roles(vec![
        role(1, "everyone", Permissions::SEND_MESSAGES, 9),
        role(2, "davetçi", Permissions::CREATE_INVITES, 1),
        role(3, "kapıcı", Permissions::MANAGE_CHANNELS | newer, 1_200),
        role(4, "kurucu", Permissions::ADMINISTRATOR, 1),
    ])
}

fn who() -> Managed {
    people(&[(1, "ada"), (2, "bora")])
}

/// With that page open, and what it shows there.
fn at_roles(page: Page, own: Permissions) -> (Ui, Receiver<Command>) {
    let (mut ui, commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, own);
    open_page(&mut ui, Page::Roles);
    answer(&mut ui, Manage::Roles, Ok(all()));
    if page != Page::Roles {
        open_page(&mut ui, page);
    }
    match page {
        Page::RolePeople(id) => answer(&mut ui, Manage::RoleMembers(id), Ok(who())),
        Page::RoleForm(Some(_)) => answer(&mut ui, Manage::Roles, Ok(all())),
        _ => {}
    }
    asked(&commands);
    ui.take_announcements();
    (ui, commands)
}

fn of_role(key: Key, role: &str) -> String {
    let of = duydas_i18n::args!(role = role);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &of)
}

/// Goes there with the Tab key, and presses Enter: unlike with [`push`], the button has the keys.
fn press_on(ui: &mut Ui, name: &str) {
    for _ in 0..99 {
        if focused(ui) == name {
            press(ui, KeyName::Enter, false);
            return;
        }
        press(ui, KeyName::Tab, false);
    }
    panic!("{name}: {:?}", names(ui));
}

fn with_role(key: Key, name: &str, role: &str) -> String {
    let of = duydas_i18n::args!(name = name, role = role);
    Localizer::new(UiLocale::SHIPPED[0]).tr_args(key, &of)
}

fn give(name: &str) -> Manage {
    Manage::GiveRole {
        role_id: 2,
        name: name.to_owned(),
    }
}

fn take(user_id: u64, name: &str) -> Manage {
    Manage::TakeRole {
        role_id: 2,
        user_id,
        name: name.to_owned(),
    }
}

fn create(name: &str, permissions: Permissions) -> Manage {
    Manage::CreateRole {
        name: name.to_owned(),
        permissions,
    }
}

fn change(role_id: u64, name: &str, permissions: Permissions) -> Manage {
    Manage::ChangeRole {
        role_id,
        name: name.to_owned(),
        permissions,
    }
}

#[test]
fn whoever_gives_roles_sees_them_and_only_an_administrator_changes_them() {
    for (own, is_admin) in [
        (Permissions::MANAGE_ROLES, false),
        (Permissions::ADMINISTRATOR, true),
    ] {
        let (mut ui, _commands) = at_roles(Page::Roles, own);
        for said in [
            words(Key::RoleEveryone),
            words(Key::PermissionSendMessages),
            "davetçi".to_owned(),
            "1 person".to_owned(),
            "1,200 people".to_owned(),
            format!(
                "{} · {}",
                words(Key::PermissionManageChannels),
                words(Key::PermissionOthers)
            ),
            words(Key::PermissionAdministrator),
            words(Key::RoleOperatorOnly),
        ] {
            assert!(is_in_tree(&mut ui, &said), "{said} in {:?}", names(&mut ui));
        }
        assert!(!is_in_tree(&mut ui, "9 people"), "everyone has it");
        assert_eq!(has_button(&mut ui, &words(Key::RoleNew)), is_admin);
        let everyone = words(Key::RoleEveryone);
        for (name, people, changes, removes) in [
            (&*everyone, false, is_admin, false),
            ("davetçi", true, is_admin, is_admin),
            ("kurucu", true, false, false),
        ] {
            let mut has = |key| has_button(&mut ui, &of_role(key, name));
            assert_eq!(has(Key::RolePeopleLabel), people, "{name}");
            assert_eq!(has(Key::RoleChangeLabel), changes, "{name}");
            assert_eq!(has(Key::RoleRemoveLabel), removes, "{name}");
        }
    }
    let (mut ui, _commands) = start(UiLocale::SHIPPED[0], SIZES[0], 1.0);
    permit(&mut ui, Permissions::MANAGE_CHANNELS);
    assert!(!has_button(&mut ui, &words(Key::RolesHeading)));
}

#[test]
fn a_role_is_made_with_what_is_chosen() {
    let (mut ui, commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
    assert_eq!(focused(&mut ui), words(Key::RoleName));
    press_on(&mut ui, &words(Key::RoleCreate));
    assert_eq!(focused(&mut ui), words(Key::RoleName));
    assert_eq!(ui.take_announcements(), [words(Key::RoleNameWrong)]);
    assert!(is_in_tree(&mut ui, &words(Key::RoleNameWrong)));
    type_text(&mut ui, " karşılama ");
    for key in [
        Key::PermissionCreateInvites,
        Key::PermissionManageRoles,
        Key::PermissionManageRoles,
        Key::PermissionManageChannels,
    ] {
        choose(&mut ui, &words(key));
    }
    let wanted = create(
        "karşılama",
        Permissions::CREATE_INVITES | Permissions::MANAGE_CHANNELS,
    );
    push(&mut ui, &words(Key::RoleCreate));
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    let again = buttons(&tree(&mut ui), &words(Key::RoleCreate));
    assert!(matches!(again[..], [(_, false)]), "once: {again:?}");
    // Another role has the name, so the user changes it.
    answer(&mut ui, wanted.clone(), Err(Unmanaged::NameTaken));
    assert_eq!(ui.take_announcements(), [words(Key::RoleNameTaken)]);
    assert_eq!(focused(&mut ui), words(Key::RoleName));
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    answer(&mut ui, wanted.clone(), Err(Unmanaged::Failed));
    assert_eq!(focused(&mut ui), words(Key::RoleName));
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    asked(&commands);
    answer(&mut ui, wanted, Ok(Managed::Done));
    // The list is there again, and comes anew.
    assert_eq!(ui.take_announcements(), [words(Key::RoleSaved)]);
    assert_eq!(asked(&commands), [Manage::Roles]);
    assert_eq!(focused(&mut ui), words(Key::RoleNew));
    // The next one has nothing of it.
    push(&mut ui, &words(Key::RoleNew));
    type_text(&mut ui, "b");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [create("b", Permissions::empty())]);
}

/// It was allowed once, and the server lets a role keep it.
#[test]
fn a_role_with_a_name_from_before_can_be_changed() {
    let old = "צוות\u{200f}";
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    let now = role(2, old, Permissions::CREATE_INVITES, 1);
    answer(&mut ui, Manage::Roles, Ok(Managed::Roles(vec![now])));
    choose(&mut ui, &words(Key::PermissionCreateInvites));
    push(&mut ui, &words(Key::RoleSave));
    let nothing = change(2, old, Permissions::empty());
    assert_eq!(asked(&commands), std::slice::from_ref(&nothing));
    answer(&mut ui, nothing, Err(Unmanaged::Failed));
    ui.take_announcements();
    // But it is not for a new one.
    type_text(&mut ui, "x");
    push(&mut ui, &words(Key::RoleSave));
    assert_eq!(asked(&commands), []);
    assert_eq!(ui.take_announcements(), [words(Key::RoleNameWrong)]);
}

/// The server may know more than this app does.
#[test]
fn a_changed_role_keeps_what_the_app_does_not_know() {
    let (mut ui, commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
    push(&mut ui, &of_role(Key::RoleChangeLabel, "kapıcı"));
    assert!(is_in_tree(
        &mut ui,
        &of_role(Key::RoleChangeHeading, "kapıcı")
    ));
    assert_eq!(focused(&mut ui), words(Key::RoleName));
    type_text(&mut ui, "lar");
    choose(&mut ui, &words(Key::PermissionManageChannels));
    assert_eq!(asked(&commands), [Manage::Roles]);
    // Not before it is known what it is now, which is said.
    ui.take_announcements();
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), []);
    assert_eq!(ui.take_announcements(), [words(Key::ListLoading)]);
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    answer(&mut ui, Manage::Roles, Ok(all()));
    assert!(!is_in_tree(&mut ui, &words(Key::ListLoading)));
    push(&mut ui, &words(Key::RoleSave));
    let newer = Permissions::from_bits_retain(1 << 40);
    assert_eq!(asked(&commands), [change(3, "kapıcılar", newer)]);
}

#[test]
fn the_role_of_everyone_keeps_its_name() {
    let (mut ui, commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
    let everyone = words(Key::RoleEveryone);
    press_on(&mut ui, &of_role(Key::RoleChangeLabel, &everyone));
    answer(&mut ui, Manage::Roles, Ok(all()));
    asked(&commands);
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    assert!(!is_in_tree(&mut ui, &words(Key::RoleName)));
    choose(&mut ui, &words(Key::PermissionSendMessages));
    push(&mut ui, &words(Key::RoleSave));
    let wanted = change(1, "everyone", Permissions::empty());
    assert_eq!(asked(&commands), std::slice::from_ref(&wanted));
    answer(&mut ui, wanted, Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), words(Key::RoleSave));
}

/// The list may still be on its way when the user goes on to one of its roles.
#[test]
fn a_page_about_a_role_does_not_need_the_list_any_more() {
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(1)), Permissions::ADMINISTRATOR);
    answer(&mut ui, Manage::Roles, Err(Unmanaged::Unreachable));
    let heading = of_role(Key::RoleChangeHeading, &words(Key::RoleEveryone));
    assert!(is_in_tree(&mut ui, &heading));
    assert!(!is_in_tree(&mut ui, &words(Key::RoleName)));
    // But it cannot be saved without knowing what it is now.
    let is_free = |ui: &mut Ui| {
        let save = buttons(&tree(ui), &words(Key::RoleSave));
        save.iter().any(|(_, is_free)| *is_free)
    };
    assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
    assert!(!is_free(&mut ui));
    push(&mut ui, &words(Key::TryAgain));
    assert_eq!(asked(&commands), [Manage::Roles]);
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)) && !is_free(&mut ui));
    answer(&mut ui, Manage::Roles, Ok(all()));
    push(&mut ui, &words(Key::RoleSave));
    let same = change(1, "everyone", Permissions::SEND_MESSAGES);
    assert_eq!(asked(&commands), [same]);

    let (mut ui, commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    answer(&mut ui, Manage::Roles, Err(Unmanaged::Unreachable));
    type_text(&mut ui, "cem");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [give("cem")]);
    answer(&mut ui, give("cem"), Ok(Managed::Done));
    let given = with_role(Key::RoleGiven, "cem", "davetçi");
    assert!(ui.take_announcements().contains(&given));
}

#[test]
fn a_role_is_removed_only_after_a_question() {
    let (mut ui, commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
    let button = of_role(Key::RoleRemoveLabel, "davetçi");
    push(&mut ui, &button);
    assert!(is_in_tree(&mut ui, &of_role(Key::RoleRemoveAsk, "davetçi")));
    let ask = cancel(&of_role(Key::RoleRemoveAsk, "davetçi"));
    assert_eq!(focused(&mut ui), ask);
    push(&mut ui, &ask);
    assert_eq!(focused(&mut ui), button);
    assert_eq!(asked(&commands), []);
    push(&mut ui, &button);
    push(&mut ui, &words(Key::RoleRemove));
    let remove = Manage::RemoveRole(2);
    assert_eq!(asked(&commands), std::slice::from_ref(&remove));
    answer(&mut ui, remove.clone(), Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), button);
    press_on(&mut ui, &button);
    press_on(&mut ui, &words(Key::RoleRemove));
    ui.take_announcements();
    answer(&mut ui, remove, Ok(Managed::Done));
    assert_eq!(ui.take_announcements(), [words(Key::RoleRemoved)]);
    assert!(!has_button(&mut ui, &button));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    // The question is over, so the list that comes then does not take the keys to it.
    press(&mut ui, KeyName::Tab, false);
    let there = focused(&mut ui);
    assert_ne!(there, words(Key::PageClose));
    let left = vec![role(1, "everyone", Permissions::SEND_MESSAGES, 9)];
    answer(&mut ui, Manage::Roles, Ok(Managed::Roles(left)));
    assert_eq!(focused(&mut ui), there);
}

#[test]
fn a_role_is_given_and_taken_by_name() {
    let (mut ui, commands) = at_roles(Page::Roles, Permissions::MANAGE_ROLES);
    push(&mut ui, &of_role(Key::RolePeopleLabel, "davetçi"));
    assert_eq!(asked(&commands), [Manage::RoleMembers(2)]);
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    answer(&mut ui, Manage::RoleMembers(2), Ok(who()));
    assert!(is_in_tree(
        &mut ui,
        &of_role(Key::RolePeopleHeading, "davetçi")
    ));
    ui.take_announcements();
    press_on(&mut ui, &words(Key::RoleGive));
    assert_eq!(asked(&commands), [], "nobody is named");
    assert_eq!(ui.take_announcements(), Vec::<String>::new());
    assert_eq!(focused(&mut ui), words(Key::PersonName));
    type_text(&mut ui, "ç");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(ui.take_announcements(), [named(Key::PersonUnknown, "ç")]);
    press(&mut ui, KeyName::Backspace, false);
    type_text(&mut ui, "Cem");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [give("cem")]);
    answer(&mut ui, give("cem"), Ok(Managed::Done));
    let given = with_role(Key::RoleGiven, "cem", "davetçi");
    assert_eq!(ui.take_announcements(), std::slice::from_ref(&given));
    assert!(is_in_tree(&mut ui, &given));
    assert_eq!(asked(&commands), [Manage::RoleMembers(2)]);
    // The field is empty again, and has the keys.
    type_text(&mut ui, "deniz");
    press_on(&mut ui, &words(Key::RoleGive));
    assert_eq!(asked(&commands), [give("deniz")]);
    answer(&mut ui, give("deniz"), Err(Unmanaged::NotAllowed));
    assert_eq!(focused(&mut ui), words(Key::PersonName));
    assert_eq!(ui.take_announcements(), [words(Key::RoleGiveNotAllowed)]);
    asked(&commands);

    let button = named(Key::RoleTakeLabel, "bora");
    push(&mut ui, &button);
    assert!(has_row(&mut ui, &named(Key::RoleTakeAsk, "bora")));
    push(&mut ui, &words(Key::RoleTake));
    assert_eq!(asked(&commands), [take(2, "bora")]);
    answer(&mut ui, take(2, "bora"), Err(Unmanaged::NotAllowed));
    assert_eq!(ui.take_announcements(), [words(Key::RoleTakeNotAllowed)]);
    assert_eq!(focused(&mut ui), button);
    answer(&mut ui, take(2, "bora"), Ok(Managed::Done));
    let taken = with_role(Key::RoleTaken, "bora", "davetçi");
    assert_eq!(ui.take_announcements(), [taken]);
    assert!(!has_row(&mut ui, "bora"));
    assert_eq!(focused(&mut ui), words(Key::PersonName));
}

/// Whoever gives up the role that lets them see the page cannot go on there.
#[test]
fn a_role_of_ones_own_can_be_given_up() {
    let (mut ui, commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    push(&mut ui, &words(Key::RoleLayDown));
    assert!(has_row(&mut ui, &words(Key::RoleLayDownAsk)));
    push(&mut ui, &words(Key::RoleLayDown));
    assert_eq!(asked(&commands), [take(1, "ada")]);
    ui.take_announcements();
    answer(&mut ui, take(1, "ada"), Ok(Managed::Done));
    let taken = with_role(Key::RoleTaken, "ada", "davetçi");
    assert_eq!(ui.take_announcements(), [taken]);
    permit(&mut ui, Permissions::empty());
    assert_eq!(ui.take_announcements(), [words(Key::ManageNotAllowed)]);
    assert!(is_in_tree(&mut ui, &words(Key::ManageNotAllowed)));
    assert!(!has_row(&mut ui, "bora"));
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    // The list was asked for again before, and is not on the page.
    let no = Err(Unmanaged::NotAllowed);
    answer(&mut ui, Manage::RoleMembers(2), no);
    assert_eq!(ui.take_announcements(), Vec::<String>::new());
}

/// What someone types next must not end up in a channel.
#[test]
fn whoever_is_no_administrator_any_more_cannot_go_on_with_a_role() {
    let (mut ui, _commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
    push(&mut ui, &of_role(Key::RoleRemoveLabel, "davetçi"));
    permit(&mut ui, Permissions::MANAGE_ROLES);
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    assert!(!is_in_tree(
        &mut ui,
        &of_role(Key::RoleRemoveAsk, "davetçi")
    ));

    let (mut ui, _commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    press_on(&mut ui, &named(Key::RoleTakeLabel, "bora"));
    permit(&mut ui, Permissions::empty());
    assert_eq!(focused(&mut ui), words(Key::PageClose));

    let (mut ui, commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
    type_text(&mut ui, "Yeni");
    permit(&mut ui, Permissions::MANAGE_ROLES);
    assert!(!has_button(&mut ui, &words(Key::RoleCreate)));
    press(&mut ui, KeyName::Space, false);
    type_text(&mut ui, "ekip");
    press(&mut ui, KeyName::Enter, false);
    assert!(is_in_tree(&mut ui, &words(Key::ManageNotAllowed)));
    assert_eq!(sent(&commands), []);
}

/// The list on the page is older than what was just saved, or saved by someone else.
#[test]
fn a_form_does_not_bring_back_what_is_not_there_any_more() {
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    choose(&mut ui, &words(Key::PermissionCreateInvites));
    push(&mut ui, &words(Key::RoleSave));
    let nothing = change(2, "davetçi", Permissions::empty());
    assert_eq!(asked(&commands), std::slice::from_ref(&nothing));
    // Nor can it be opened again before the answer.
    push(&mut ui, &words(Key::RolesBack));
    let again = buttons(&tree(&mut ui), &of_role(Key::RoleChangeLabel, "davetçi"));
    assert!(matches!(again[..], [(_, false)]), "{again:?}");
    answer(&mut ui, nothing.clone(), Ok(Managed::Done));
    asked(&commands);
    push(&mut ui, &of_role(Key::RoleChangeLabel, "davetçi"));
    assert_eq!(asked(&commands), [Manage::Roles], "as it is now");
    let now = |name, permissions| Ok(Managed::Roles(vec![role(2, name, permissions, 1)]));
    answer(&mut ui, Manage::Roles, now("davetçi", Permissions::empty()));
    push(&mut ui, &words(Key::RoleSave));
    assert_eq!(asked(&commands), std::slice::from_ref(&nothing));
    answer(&mut ui, nothing.clone(), Ok(Managed::Done));
    // What is changed back before the answer is the user's own.
    push(&mut ui, &of_role(Key::RoleChangeLabel, "davetçi"));
    let invites = Permissions::CREATE_INVITES;
    answer(&mut ui, Manage::Roles, now("davetçi", invites));
    choose(&mut ui, &words(Key::PermissionCreateInvites));
    asked(&commands);
    push(&mut ui, &words(Key::RoleSave));
    assert_eq!(asked(&commands), std::slice::from_ref(&nothing));
    choose(&mut ui, &words(Key::PermissionCreateInvites));
    answer(&mut ui, nothing, Ok(Managed::Done));
    assert_eq!(asked(&commands), [Manage::Roles]);
    answer(&mut ui, Manage::Roles, now("davetçi", Permissions::empty()));
    push(&mut ui, &words(Key::RoleSave));
    assert_eq!(asked(&commands), [change(2, "davetçi", invites)]);

    // Someone else changed it, while the user did something else to it.
    let send = Permissions::SEND_MESSAGES;
    let channels = Permissions::MANAGE_CHANNELS;
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    choose(&mut ui, &words(Key::PermissionManageChannels));
    answer(&mut ui, Manage::Roles, now("konuk", send));
    push(&mut ui, &words(Key::RoleSave));
    assert_eq!(asked(&commands), [change(2, "konuk", send | channels)]);
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    type_text(&mut ui, "ler");
    choose(&mut ui, &words(Key::PermissionCreateInvites));
    answer(&mut ui, Manage::Roles, now("konuk", send | invites));
    push(&mut ui, &words(Key::RoleSave));
    let renamed = change(2, "davetçiler", send);
    assert_eq!(asked(&commands), std::slice::from_ref(&renamed));
    answer(&mut ui, renamed, Ok(Managed::Done));
    // The list knows it before it comes anew.
    assert!(has_button(
        &mut ui,
        &of_role(Key::RoleChangeLabel, "davetçiler")
    ));
}

/// The answer may come when the user is in another form, or has gone on in the same one.
#[test]
fn an_answer_does_not_take_what_was_typed_since() {
    for done in [Ok(Managed::Done), Err(Unmanaged::Failed)] {
        let (mut ui, commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
        type_text(&mut ui, "a");
        press(&mut ui, KeyName::Enter, false);
        push(&mut ui, &words(Key::RolesBack));
        push(&mut ui, &words(Key::RoleNew));
        type_text(&mut ui, "kapı");
        asked(&commands);
        answer(&mut ui, create("a", Permissions::empty()), done);
        type_text(&mut ui, "cı");
        press(&mut ui, KeyName::Enter, false);
        let wanted = create("kapıcı", Permissions::empty());
        assert_eq!(asked(&commands).last(), Some(&wanted));
    }
    // Nor does it bring them back from another page, or move the keys there.
    for done in [Ok(Managed::Done), Err(Unmanaged::Failed)] {
        let (mut ui, _commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
        type_text(&mut ui, "a");
        press(&mut ui, KeyName::Enter, false);
        push(&mut ui, &words(Key::RolesBack));
        push(&mut ui, &of_role(Key::RolePeopleLabel, "davetçi"));
        press(&mut ui, KeyName::Tab, false);
        let there = focused(&mut ui);
        assert_ne!(there, words(Key::PersonName));
        answer(&mut ui, create("a", Permissions::empty()), done);
        assert_eq!(focused(&mut ui), there);
        assert!(has_button(&mut ui, &words(Key::RoleGive)));
    }
    // Nor does it take the keys from where they are in another form.
    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    push(&mut ui, &words(Key::RoleSave));
    push(&mut ui, &words(Key::RolesBack));
    push(&mut ui, &words(Key::RoleNew));
    press(&mut ui, KeyName::Tab, false);
    let there = focused(&mut ui);
    assert_ne!(there, words(Key::RoleName));
    asked(&commands);
    let first = change(2, "davetçi", Permissions::CREATE_INVITES);
    answer(&mut ui, first, Err(Unmanaged::Unreachable));
    assert_eq!(focused(&mut ui), there);
}

/// Someone else may have removed the role, or taken it from them.
#[test]
fn what_is_gone_meanwhile_is_told_and_does_not_keep_the_keys() {
    let (mut ui, commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
    push(&mut ui, &of_role(Key::RoleRemoveLabel, "davetçi"));
    push(&mut ui, &words(Key::RoleRemove));
    asked(&commands);
    ui.take_announcements();
    let no = || Err(Unmanaged::NotAllowed);
    answer(&mut ui, Manage::RemoveRole(2), no());
    assert_eq!(ui.take_announcements(), [words(Key::RoleGone)]);
    assert_eq!(asked(&commands), [Manage::Roles]);
    let left = vec![role(1, "everyone", Permissions::SEND_MESSAGES, 9)];
    answer(&mut ui, Manage::Roles, Ok(Managed::Roles(left.clone())));
    assert_eq!(focused(&mut ui), words(Key::PageClose));

    let (mut ui, commands) = at_roles(Page::RoleForm(Some(2)), Permissions::ADMINISTRATOR);
    push(&mut ui, &words(Key::RoleSave));
    asked(&commands);
    let first = change(2, "davetçi", Permissions::CREATE_INVITES);
    answer(&mut ui, first, no());
    assert_eq!(ui.take_announcements(), [words(Key::RoleGone)]);
    assert_eq!(asked(&commands), [Manage::Roles]);
    answer(&mut ui, Manage::Roles, Ok(Managed::Roles(left)));
    let heading = of_role(Key::RoleChangeHeading, "davetçi");
    assert!(is_in_tree(&mut ui, &heading));

    for list in [Ok(people(&[(1, "ada")])), no()] {
        let (mut ui, _commands) = at_roles(Page::RolePeople(2), Permissions::ADMINISTRATOR);
        push(&mut ui, &named(Key::RoleTakeLabel, "bora"));
        push(&mut ui, &words(Key::RoleTake));
        answer(&mut ui, take(2, "bora"), no());
        answer(&mut ui, Manage::RoleMembers(2), list);
        assert_eq!(focused(&mut ui), words(Key::PersonName));
    }
}

#[test]
fn a_question_about_a_role_stays_when_another_right_is_lost() {
    let roles = Permissions::MANAGE_ROLES;
    for before in [roles | Permissions::MANAGE_CHANNELS, ALL] {
        let (mut ui, _commands) = at_roles(Page::RolePeople(2), before);
        push(&mut ui, &named(Key::RoleTakeLabel, "bora"));
        permit(&mut ui, roles);
        let ask = cancel(&named(Key::RoleTakeAsk, "bora"));
        assert_eq!(focused(&mut ui), ask);
    }
}

/// While the people of another role are on their way, those of the last one are not theirs.
#[test]
fn each_role_has_its_own_people() {
    let (mut ui, commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    type_text(&mut ui, "ce");
    push(&mut ui, &words(Key::RolesBack));
    push(&mut ui, &of_role(Key::RolePeopleLabel, "kapıcı"));
    assert!(!has_row(&mut ui, "bora"));
    assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
    assert!(is_in_tree(
        &mut ui,
        &of_role(Key::RolePeopleHeading, "kapıcı")
    ));
    // Someone of the first role was taken out of it meanwhile.
    answer(&mut ui, Manage::RoleMembers(3), Ok(who()));
    answer(&mut ui, take(2, "bora"), Ok(Managed::Done));
    assert!(has_row(&mut ui, "bora"));
    // What was typed for the first role is gone, and what was typed since a request stays.
    asked(&commands);
    type_text(&mut ui, "cem");
    press(&mut ui, KeyName::Enter, false);
    type_text(&mut ui, "ile");
    let first = Manage::GiveRole {
        role_id: 3,
        name: "cem".to_owned(),
    };
    assert_eq!(asked(&commands), std::slice::from_ref(&first));
    answer(&mut ui, first, Ok(Managed::Done));
    press(&mut ui, KeyName::Enter, false);
    let second = Manage::GiveRole {
        role_id: 3,
        name: "cemile".to_owned(),
    };
    assert_eq!(asked(&commands).last(), Some(&second));
}

/// Only whoever runs the server decides about administrators.
#[test]
fn a_role_of_administrators_can_only_be_looked_at() {
    let (mut ui, _commands) = at_roles(Page::RolePeople(4), Permissions::ADMINISTRATOR);
    assert!(has_row(&mut ui, "bora"));
    // There is no field to have the keys.
    assert_eq!(focused(&mut ui), words(Key::PageClose));
    assert!(is_in_tree(&mut ui, &words(Key::RoleOperatorOnly)));
    for key in [Key::RoleGive, Key::RoleLayDown] {
        assert!(!has_button(&mut ui, &words(key)));
    }
    assert!(!has_button(&mut ui, &named(Key::RoleTakeLabel, "bora")));
}

#[test]
fn lists_about_roles_can_be_asked_for_again() {
    for (page, list) in [
        (Page::Roles, Manage::Roles),
        (Page::RolePeople(2), Manage::RoleMembers(2)),
    ] {
        let (mut ui, commands) = at_roles(page, Permissions::MANAGE_ROLES);
        answer(&mut ui, list.clone(), Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), [words(Key::ListFailed)]);
        push(&mut ui, &words(Key::TryAgain));
        assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
        assert_eq!(asked(&commands), std::slice::from_ref(&list));
        // The answer for another role is not for this page.
        answer(&mut ui, Manage::RoleMembers(3), Ok(who()));
        assert!(is_in_tree(&mut ui, &words(Key::ListLoading)));
        push(&mut ui, &words(Key::PageClose));
        ui.take_announcements();
        answer(&mut ui, list, Err(Unmanaged::Unreachable));
        assert_eq!(ui.take_announcements(), Vec::<String>::new());
    }
    let (mut ui, _commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    answer(&mut ui, Manage::RoleMembers(2), Ok(people(&[])));
    assert!(is_in_tree(&mut ui, &words(Key::RolePeopleNone)));
}

#[test]
fn whatever_did_not_work_with_a_role_has_words() {
    for what in [
        create("a", Permissions::empty()),
        change(2, "a", Permissions::empty()),
        Manage::RemoveRole(2),
        give("cem"),
        take(2, "bora"),
    ] {
        let (mut ui, _commands) = at_roles(Page::Roles, Permissions::ADMINISTRATOR);
        for why in [
            Unmanaged::NotAllowed,
            Unmanaged::NameTaken,
            Unmanaged::NoSuchUser,
            Unmanaged::TooMany,
            Unmanaged::MayBeDone,
            Unmanaged::Failed,
        ] {
            answer(&mut ui, what.clone(), Err(why));
            let told = ui.take_announcements();
            assert_eq!(told.len(), 1, "{what:?} {why:?}");
            assert!(is_in_tree(&mut ui, &told[0]), "{what:?} {why:?}");
        }
    }
    let (mut ui, _commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
    let many = create("a", Permissions::empty());
    answer(&mut ui, many, Err(Unmanaged::TooMany));
    assert_eq!(ui.take_announcements(), [words(Key::RolesTooMany)]);
}

#[test]
fn the_names_of_the_buttons_begin_with_what_they_show() {
    for locale in UiLocale::SHIPPED {
        let l = Localizer::new(locale);
        let role = duydas_i18n::args!(role = "a");
        let name = duydas_i18n::args!(name = "bora");
        for (shown, called) in [
            (Key::RolePeople, l.tr_args(Key::RolePeopleLabel, &role)),
            (Key::RoleChange, l.tr_args(Key::RoleChangeLabel, &role)),
            (Key::RoleRemove, l.tr_args(Key::RoleRemoveLabel, &role)),
            (Key::RoleTake, l.tr_args(Key::RoleTakeLabel, &name)),
        ] {
            let shown = l.tr(shown);
            assert!(called.starts_with(&shown), "{called:?}, {shown:?}");
        }
    }
}

/// In every language and size, with the pages that have the most on them.
#[test]
fn the_pages_about_roles_can_be_drawn_everywhere() {
    for locale in UiLocale::SHIPPED {
        for size in SIZES {
            let (mut ui, _commands) = start(locale, size, 1.0);
            permit(&mut ui, Permissions::ADMINISTRATOR);
            open_page(&mut ui, Page::Roles);
            answer(&mut ui, Manage::Roles, Ok(all()));
            for page in [
                Page::RolePeople(2),
                Page::RoleForm(Some(3)),
                NEW,
                Page::Roles,
            ] {
                open_page(&mut ui, page);
                assert!(!names(&mut ui).is_empty());
            }
        }
    }
}

/// The question about someone may be open still when the user goes on to type a name.
#[test]
fn a_question_that_goes_away_does_not_take_the_keys_from_a_field() {
    for list in [
        Ok(people(&[(1, "ada"), (5, "cem")])),
        Err(Unmanaged::Failed),
    ] {
        let (mut ui, commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
        push(&mut ui, &named(Key::RoleTakeLabel, "bora"));
        while focused(&mut ui) != words(Key::PersonName) {
            press(&mut ui, KeyName::Tab, true);
        }
        type_text(&mut ui, "cem");
        press(&mut ui, KeyName::Enter, false);
        answer(&mut ui, give("cem"), Ok(Managed::Done));
        type_text(&mut ui, "de");
        asked(&commands);
        answer(&mut ui, Manage::RoleMembers(2), list);
        type_text(&mut ui, "niz");
        press(&mut ui, KeyName::Enter, false);
        let heading = of_role(Key::RolePeopleHeading, "davetçi");
        assert!(is_in_tree(&mut ui, &heading));
        assert_eq!(sent(&commands), []);
    }
}

#[test]
fn whoever_may_not_do_it_any_more_is_told_once() {
    let (mut ui, _commands) = at_roles(NEW, Permissions::ADMINISTRATOR);
    type_text(&mut ui, "a");
    press(&mut ui, KeyName::Enter, false);
    ui.take_announcements();
    let no = || Err(Unmanaged::NotAllowed);
    answer(&mut ui, create("a", Permissions::empty()), no());
    assert_eq!(ui.take_announcements(), [words(Key::ManageNotAllowed)]);
    permit(&mut ui, Permissions::MANAGE_ROLES);
    assert_eq!(ui.take_announcements(), Vec::<String>::new());
    // Nor is told what is not on the page.
    permit(&mut ui, Permissions::empty());
    push(&mut ui, &words(Key::RolesBack));
    ui.take_announcements();
    answer(&mut ui, Manage::Roles, no());
    assert_eq!(ui.take_announcements(), Vec::<String>::new());
}

/// Nothing can be saved until the list is there, so the button cannot have the keys either. It must
/// not take them later, when the user is somewhere else.
#[test]
fn the_keys_do_not_wait_for_a_button() {
    for list in [Ok(all()), Err(Unmanaged::Unreachable)] {
        let (mut ui, commands) = at_roles(Page::RoleForm(Some(1)), Permissions::ADMINISTRATOR);
        choose(&mut ui, &words(Key::PermissionCreateInvites));
        press_on(&mut ui, &words(Key::RoleSave));
        let sent = asked(&commands);
        answer(&mut ui, sent[0].clone(), Err(Unmanaged::MayBeDone));
        assert_eq!(focused(&mut ui), words(Key::PageClose));
        let there = words(Key::PermissionManageRoles);
        while focused(&mut ui) != there {
            press(&mut ui, KeyName::Tab, false);
        }
        asked(&commands);
        answer(&mut ui, Manage::Roles, list);
        assert_eq!(focused(&mut ui), there);
        press(&mut ui, KeyName::Space, false);
        assert_eq!(asked(&commands), []);
    }
}

/// Also when the user went there with the Tab key and has not typed yet.
#[test]
fn a_new_list_does_not_take_the_keys_from_a_field() {
    let (mut ui, commands) = at_roles(Page::RolePeople(2), Permissions::MANAGE_ROLES);
    push(&mut ui, &named(Key::RoleTakeLabel, "bora"));
    while focused(&mut ui) != words(Key::PersonName) {
        press(&mut ui, KeyName::Tab, true);
    }
    asked(&commands);
    let list = people(&[(1, "ada"), (7, "eda")]);
    answer(&mut ui, Manage::RoleMembers(2), Ok(list));
    assert!(has_row(&mut ui, "eda") && !has_row(&mut ui, "bora"));
    type_text(&mut ui, "cem");
    press(&mut ui, KeyName::Enter, false);
    assert_eq!(asked(&commands), [give("cem")]);
}
