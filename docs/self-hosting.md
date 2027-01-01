# Self-hosting

`duydas-server` is one program that needs a PostgreSQL database. **There is no release yet,** so you build both the server and the [app](../README.md#english) from source.

## What you need

- **Linux, macOS, or Windows 11 or Windows Server 2022 and later** (ADR 0057).
- **PostgreSQL 15 or later**, with UTF-8 as the database's encoding.
- **A certificate**, either for the server itself or for a reverse proxy in front of it. The server speaks TLS 1.3 only, and its own certificate has to have an ECDSA key on the curve P-256 or P-384, not RSA. That is what Certbot makes by default since version 2.
- To build it: Rust and a C compiler, as in the [README](../README.md#english).

```sh
cargo build --release -p duydas-server
```

The program is `target/release/duydas-server`, or `duydas-server.exe` on Windows.

## The database

Make a user and a database that belongs to it. The server makes its tables itself, in the schema `public`, for which its user has to own the database (ADR 0065).

```sql
CREATE USER duydas PASSWORD '…';
CREATE DATABASE duydas OWNER duydas ENCODING 'UTF8' TEMPLATE template0;
```

The password has to be ASCII, and should be long and random. It has to be stored as SCRAM-SHA-256, which has been the default since PostgreSQL 14. One that an older version stored as MD5 has to be set again (ADR 0064).

The server opens 21 connections: 20 that `DUYDAS_DATABASE_CONNECTIONS` sets, and one of its own. They have to fit into PostgreSQL's `max_connections`.

## Settings

They are in the environment, or `NAME=value` lines in a file that you name with `--settings`. The environment comes first. Lines that begin with `#` are left out, and values have no quotes. A password that begins with a quote, or has a space at either end, has to be in a file of its own.

| Name | What it is | If it is not set |
|---|---|---|
| `DUYDAS_LISTEN` | Addresses with ports, with commas between them | `127.0.0.1:8080` |
| `DUYDAS_TLS_CERTIFICATE` | A file with the certificate and those that lead to an authority, in PEM (`fullchain.pem`) | No TLS |
| `DUYDAS_TLS_KEY` | A file with its private key, in PEM (`privkey.pem`) | No TLS |
| `DUYDAS_BEHIND_PROXY` | `yes` if all clients come through a reverse proxy | `no` |
| `DUYDAS_SIGN_UP` | `yes` if anyone who reaches the server may make an account, also without an [invite](#invites) | `no` |
| `DUYDAS_LARGEST_FILE_MB` | The largest file that can be sent, in MB of 1,048,576 bytes, up to 10000. With `0` nobody can send files | `25` |
| `DUYDAS_ALL_FILES_MB` | How much all [files](#files) together may have, in the same MB | `10240` |
| `DUYDAS_VOICE_ADDRESS` | The address and the UDP port at which clients reach the server's [voice](#voice), such as `203.0.113.7:3478`. With a comma, one of IPv4 and one of IPv6 | No voice |
| `DUYDAS_VOICE_LISTEN` | Where the server listens for it: one for each address above, in the same order | That address if the machine has it, and otherwise that port on all of its addresses |
| `DUYDAS_VOICE_MOST` | How many can be in calls altogether, up to 1000 | `100` |
| `DUYDAS_DATABASE_HOST` | A name or an address, or the folder of a Unix socket, such as `/run/postgresql` | `localhost` |
| `DUYDAS_DATABASE_PORT` | | `5432` |
| `DUYDAS_DATABASE_NAME` | | `duydas` |
| `DUYDAS_DATABASE_USER` | | `duydas` |
| `DUYDAS_DATABASE_PASSWORD_FILE` | A file with the password as its only line | |
| `DUYDAS_DATABASE_PASSWORD` | The password itself. A file is better: the environment can be seen by more programs | |
| `DUYDAS_DATABASE_TLS` | `yes` or `no` | `no` on the same machine, otherwise `yes` |
| `DUYDAS_DATABASE_AUTHORITY` | A file with the authority that signed the database's certificate, in PEM | The system's authorities |
| `DUYDAS_DATABASE_CONNECTIONS` | 18 to 1000 | `20` |

Over a Unix socket, PostgreSQL often asks for no password but looks at who is asking (`peer`). Then leave both passwords out, and give the database's user the name of the system's user that runs the server. If a password is set and the database does not ask for it, the server does not start.

With TLS, the database has to offer TLS 1.3 and have a certificate for the name in `DUYDAS_DATABASE_HOST`. `DUYDAS_DATABASE_TLS=no` lets everyone on the way read everything, so it is only for a network that nobody else is on, such as one between two containers.

## Starting it

```sh
duydas-server --settings /etc/duydas/server.conf serve
```

It makes its tables, or brings them up to date, and then says where it is serving. Only one server can run on a database. If the last one's machine or network failed, the database lets the next one in after about 20 seconds.

With systemd, the server gets a user of its own, and a folder for its settings:

```sh
sudo useradd --system --user-group --shell /usr/sbin/nologin duydas
sudo install target/release/duydas-server /usr/local/bin/
sudo install -d -o duydas -g duydas -m 700 /etc/duydas
```

And this is `/etc/systemd/system/duydas-server.service`:

```ini
[Unit]
Description=Duydaş server
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/duydas-server --settings /etc/duydas/server.conf serve
User=duydas
Restart=on-failure
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
```

Each connection is an open file for the system. The server takes as many as it needs, up to what systemd lets it have (`LimitNOFILE`), which is enough by default in current versions. If it is not, the server says when it starts how many clients can be connected.

`server.conf`, the password's file and the key should be readable for that user only. `systemctl stop` and Ctrl+C let the server finish what it is doing. That takes up to about 10 seconds, or longer if the database is slow.

## With its own certificate

Set `DUYDAS_TLS_CERTIFICATE` and `DUYDAS_TLS_KEY`, and `DUYDAS_LISTEN` to `[::]:443`. On Linux that takes IPv4 as well, unless `net.ipv6.bindv6only` is set. On Windows it does not, so there it is `0.0.0.0:443,[::]:443`. A port below 1024 needs `AmbientCapabilities=CAP_NET_BIND_SERVICE` in the systemd service.

The server's user has to be able to read both files. Certbot usually keeps them for root only, so let it copy them, with this as an executable file in `/etc/letsencrypt/renewal-hooks/deploy/`. Certbot runs it for every certificate that it renews, so the first line leaves out all but the server's. Run it once by hand for the first certificate, with `RENEWED_LINEAGE` set to that folder.

```sh
#!/bin/sh
[ "$RENEWED_LINEAGE" = /etc/letsencrypt/live/chat.example.org ] || exit 0
install -o duydas -g duydas -m 600 "$RENEWED_LINEAGE/fullchain.pem" "$RENEWED_LINEAGE/privkey.pem" /etc/duydas/
```

When the files change, the server notices within a minute. Nobody is disconnected for it.

## Behind a reverse proxy

Let the server listen on `127.0.0.1`, and set `DUYDAS_BEHIND_PROXY=yes`. The proxy has to add the client's address to the end of `X-Forwarded-For`, and pass WebSockets on. For nginx:

```nginx
map $http_upgrade $duydas_connection {
    default upgrade;
    ''      '';
}
limit_conn_zone $binary_remote_addr zone=duydas:10m;

server {
    listen 443 ssl;
    listen [::]:443 ssl;
    server_name chat.example.org;
    ssl_certificate     /etc/letsencrypt/live/chat.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/chat.example.org/privkey.pem;

    location / {
        limit_conn duydas 100;
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $duydas_connection;
        proxy_read_timeout 5m;
        proxy_send_timeout 5m;
    }
}
```

**Nobody but the proxy may reach the server then.** Otherwise clients can make up where they come from, and the limits on wrong passwords for each address do not hold. If the server listens on an address that others can reach, a firewall or a network of its own has to see to that.

The server lets one address have an eighth of its connections, so that nobody can keep everybody else out. Behind a proxy it cannot tell, as all connections have the proxy's address. That is why the proxy has a limit of its own above. Each person who is online needs one connection, another one during a call if UDP does not get through, and a few more for a moment. Raise it if more people than that share an address.

nginx itself has to have room for much more than that, or it is full before the limit is reached: each of these connections takes two of its [`worker_connections`](https://nginx.org/en/docs/ngx_core_module.html#worker_connections). It counts each IPv6 address by itself, and someone can have many of those. A firewall can limit a whole network.

If the proxy does not send the address, or `DUYDAS_BEHIND_PROXY` was forgotten for a proxy on the same machine, the server says so in its log.

## If somebody floods it

If the log says that there is little room left for new connections, somebody may be filling the server with them. It then closes the oldest ones of clients that are not signed in, so whoever is connected stays, and others can still sign in ([ADR 0131](adr/0131-strangers-give-way.md)). If the machine or its line cannot keep up, the server cannot help itself any more:

- Ask whoever hosts the machine whether they filter such floods. Many do so when it is asked for.
- Let the firewall limit new connections for each address. This allows 20 a second to port 443, and 100 at once:

  ```sh
  sudo iptables -I INPUT -p tcp --dport 443 --syn -m hashlimit --hashlimit-name duydas \
    --hashlimit-mode srcip --hashlimit-above 20/second --hashlimit-burst 100 -j DROP
  ```

  `ip6tables` takes the same with `--hashlimit-srcmask 64`. A whole school or company can be behind one address, so take it out again afterwards.

## With Docker

There is no image to download yet, but the repository has what it takes to build one, and a file for Compose that starts it with a database ([ADR 0084](adr/0084-container-image.md)). In place of all the steps above, on Linux:

```sh
cd apps/duydas-server
mkdir secrets
openssl rand -hex 32 > secrets/database-password
sudo cp /etc/letsencrypt/live/chat.example.org/fullchain.pem secrets/
sudo cp /etc/letsencrypt/live/chat.example.org/privkey.pem secrets/
sudo chown 10001 secrets/* && sudo chmod 400 secrets/*
docker compose up --detach
```

It takes Docker Engine 27 or newer, for IPv6. In the container the server is user 10001, so that is who has to be able to read the files. With SELinux or with Docker that does not run as root this may take more, which was not tried.

The commands of the next section are then, for example, `docker compose exec server duydas-server user add ada`.

For a certificate that Certbot renews, put this into `/etc/letsencrypt/renewal-hooks/deploy/` as an executable file, with the path of your copy of the repository. It writes into the files that are there. `cp` may do that too, but `mv` and `install` make new ones, and the container keeps the ones it was started with. The server notices within a minute.

```sh
#!/bin/sh
[ "$RENEWED_LINEAGE" = /etc/letsencrypt/live/chat.example.org ] || exit 0
cd /srv/duydas/apps/duydas-server/secrets || exit 1
cat "$RENEWED_LINEAGE/fullchain.pem" > fullchain.pem
cat "$RENEWED_LINEAGE/privkey.pem" > privkey.pem
```

For [voice](#voice), put `DUYDAS_VOICE_ADDRESS=` with the machine's address and the port 3478 into a file `.env` beside `compose.yaml`. If something else on the machine has that UDP port, such as a TURN server, the containers do not start, also without voice. Then put another port into `DUYDAS_VOICE_PORT=` there, and use the same one in the address.

Other settings go into `compose.override.yaml` beside `compose.yaml`, which Compose reads as well, and Git leaves alone. For a reverse proxy on the same machine in place of the certificate it is:

```yaml
services:
  server:
    environment:
      DUYDAS_TLS_CERTIFICATE: !reset null
      DUYDAS_TLS_KEY: !reset null
      DUYDAS_BEHIND_PROXY: "yes"
    secrets: !override [database-password]
    ports: !override ["127.0.0.1:8080:8080", "3478:3478/udp"]
```

The second port is for voice, which does not go through the proxy. Without voice, or if something else on the machine has that port, leave it out.

To upgrade, stop the server, make a backup, get the new source, and start it again:

```sh
docker compose stop server
# Only you may read the backup.
(umask 077; docker compose exec -T database pg_dump --username=duydas --format=custom duydas > ~/duydas.dump)
git pull
docker compose up --detach --build --pull always
```

Do that now and then even if you do not need anything new: fixes of Debian, which the image has parts of, come with the source, and `--pull always` gets those of PostgreSQL.

And this restores such a backup. What that means is [below](#upgrades-and-backups). The second line deletes what is in the database now:

```sh
docker compose stop server
docker compose exec database dropdb --username=duydas duydas
docker compose exec database createdb --username=duydas --encoding=UTF8 --template=template0 duydas
docker compose exec -T database pg_restore --username=duydas --exit-on-error --dbname=duydas < ~/duydas.dump
docker compose up --detach
```

If the volume of the database was put back as it was instead, run `docker compose run --rm server restored` before the last line.

`docker compose down --volumes` deletes the database.

## Voice

Each channel can have a call. The server passes on what one person says to the others ([ADR 0114](adr/0114-passing-voice-on.md), [ADR 0115](adr/0115-calls.md)). The app has a button beside the channel's name to join it ([ADR 0117](adr/0117-calls-in-the-app.md)).

Voice goes over UDP if it can, and then not through the reverse proxy. So the server needs a UDP port that clients can reach directly, usually 3478, and has to know the address that they reach it at:

```sh
DUYDAS_VOICE_ADDRESS=203.0.113.7:3478
```

It has to be an address, not a name. On a machine behind a router it is the router's address, and the router has to forward the port to the machine. If the server has IPv6 too, add that: `203.0.113.7:3478,[2001:db8::7]:3478`. Let the port through the firewall, for example with `ufw allow 3478/udp`. The server says in its log at which address its voice is, but it cannot know whether clients get there.

Some networks, such as those of offices and hotels, block UDP. For whoever is in one, voice goes through a WebSocket to the server's web address instead, at `/v1/voice` ([ADR 0120](adr/0120-voice-without-udp.md)). There is nothing to set for that: a proxy that passes WebSockets on, as [above](#behind-a-reverse-proxy), passes this one on too. It is meant for those few, as voice has more gaps that way. So do not leave the UDP port closed because calls seem to work without it.

- **At most 25 people** are in one call, and `DUYDAS_VOICE_MOST` in all of them together.
- **For each listener and each person who speaks,** the server sends about 50 kb/s. A call of 25 in which 3 speak at once takes about 3.6 Mb/s out of the server.
- **The voice is encrypted** between each client and the server. The server itself could listen.

## Users and channels

These commands need the same settings as the server, so run them as its user. It can be running meanwhile, and has to have been started once.

```sh
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf user add ada
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf user add bob
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf channel add "Genel sohbet" ada
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf channel join 1 bob
```

`user add` asks for the password. It has at least 15 characters. `channel add` says the channel's number, which the other commands want, and `channel list` shows all of them. `user password` sets another one and signs the user out everywhere. If a user has turned on codes from an authenticator app and lost both the app and their recovery codes, `user drop-authenticator` lets them sign in without. Be sure that it is really them who asks. It leaves their password and sessions as they are, and `user password` leaves the codes on. The codes go by the clock of the machine with the database. If it is more than half a minute off, they are refused, so have it set by NTP. `channel leave` takes someone out of a channel, which a running server notices within a second or two. `duydas-server help` lists all commands.

## Invites

With an invite, people make their accounts themselves, and nobody else knows their passwords. This one is good for 5 accounts and holds for 7 days, and the new users are in channel 1 at once. More channels can follow, or none:

```sh
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf invite add 5 7 1
```

It prints a code that begins with `duydas_i_`. Give it to those you invite, together with the server's address. In the app they choose to create an account and put the code into its field. Anyone who sees the code can use it, so do not post it in public, and rather make several with few uses. The code is shown only this once.

`invite list` shows the invites that did not run out and are not used up: the number of each, how many accounts are left, until when, the channels, and who made it if it was not you. While they may not invite, it says so, and the invite does not hold. `invite remove` with that number takes one back. Those who used it before keep their accounts.

## Roles

Someone reads the channels that they are in. What they may do there is said by roles. Everyone has the role `everyone`, which at first lets them write, send files, join calls and speak there. To have only some people write, take that from everyone and give it to a role of its own:

```sh
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf role set everyone none
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf role add Writers send-messages
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf role give Writers ada
```

This holds for all channels, from the next message on. One that was on its way may still arrive. `role set` replaces all permissions of a role, so `role set everyone send-messages attach-files connect speak` puts it back. `role list` shows how many users have each role, and its permissions.

These are the permissions so far:

| | |
|---|---|
| `send-messages` | Write in the channels that one is in |
| `attach-files` | Send files with one's messages. This also needs `send-messages` |
| `connect` | Join the [calls](#voice) of the channels that one is in, and hear the others |
| `speak` | Be heard there |
| `manage-messages` | Delete the messages of those who may do less than oneself, in the channels that one is in. Everyone can delete their own |
| `manage-channels` | Make channels, take users into those that one is in, and take those who may do less than oneself out of them |
| `kick-members` | Take those who may do less than oneself out of all channels at once, with their roles and invites |
| `ban-members` | The same, and keep them from signing in. See who is banned, and let them back |
| `create-invites` | Make invites into the channels that one is in |
| `manage-roles` | Give roles to users who may still do less than oneself with them, and take roles from such users |
| `administrator` | All of these, also those that later versions bring, seeing everyone's invites and the [record](#removing-and-banning), and making, changing and removing roles, except for those with `administrator` |

The app has pages for channels, invites, roles, banned people and the record. Give `administrator` to few; everyone cannot have it, and only these commands can give and take it. It does not let anyone read channels that they are not in. `role take` takes a role from a user, and `role remove` removes it altogether.

If you take a role from someone whom you no longer trust, the invites that they made no longer hold, but **the roles that they gave to others stay**. The same goes for roles that an administrator made. So look at `role list` and at `role members` for each role, and take back what should not be there. The [record](#removing-and-banning) says who gave which role to whom.

## Removing and banning

This takes someone out of all channels, and takes their roles and the invites that they made. They can still sign in, and someone can take them into a channel again:

```sh
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf user remove bob
```

`user ban` does the same, ends their sessions within a second or two, and lets them sign in no more. `user banned` shows who is banned, and `user unban` lets someone back. They are in no channel then. Those with a role for it can do the same in the app to users who may do less than they may, if they are in a channel together. Anyone with `ban-members` can also let back someone whom you banned.

**A ban is for an account.** On a server that is open to everyone the same person can make another one, and otherwise anyone who may invite can let them in. Their messages stay.

`record`, and in the app the page that administrators have for it, shows what users and these commands did to others, the newest first: messages of others that were deleted, who was taken into a channel or out of one, roles that were given and taken, and who was removed, banned and let back. `-` in place of a name is a command; the app says so in words. Everything in it is deleted after a year.

## Files

Files that people send are in the database, and only those get them who are in the channel ([ADR 0106](adr/0106-files-in-messages.md)). Its disk needs room for `DUYDAS_ALL_FILES_MB`, which is 10 GiB if you do not set it, and as much again for each backup. Leave a third more free: what is deleted is used again only once the database has cleaned up, and its log takes some too. Each file counts as at least 4 KiB. Once that is used up, nobody can send files until messages with files are deleted. Text still goes through.

The server does not look at what is in a file, and does not search it for viruses. To have nobody send any, set `DUYDAS_LARGEST_FILE_MB=0`, or take `attach-files` from the roles.

## Deleted messages

The text of a deleted message is gone from the tables, and its place in the files of the database is used again after a while. But the index that the search uses keeps words that were only in that message ([ADR 0112](adr/0112-searching-messages.md)). Nobody finds them with the app, and `pg_dump` does not have them, but whoever can read the files of the database can. To take such words out of there too, such as a password that someone sent by mistake, have the index made anew. The server may be running:

```sh
sudo -u postgres psql --dbname=duydas --command='REINDEX INDEX CONCURRENTLY messages_words_idx'
```

It needs as much room again as the index has while it runs. Older backups still have the message. Whoever wrote a password into a channel should change it in any case.

## Upgrades and backups

There is no way to undo a change to the tables, and an older server does not start on a newer database. So stop the server and make a backup before each upgrade. To go back, restore that backup and start the older version.

This makes a backup, with the date in its name. The server may be running. The commands here are for a database on the same machine, whose superuser is `postgres`:

```sh
umask 077     # only you may read it
sudo -u postgres pg_dump --format=custom duydas > "duydas-$(date +%F-%H%M).dump"
```

The files that people sent are in it. With `--exclude-table-data=file_pieces` it stays small, but if you restore it, nobody can open those files any more. They do not count for `DUYDAS_ALL_FILES_MB` then.

To restore one, **stop the server first**, whichever way you restore. Then make an empty database in place of the old one, and put the backup into it. The second line deletes what is in the database now, so make a backup of that too if it can still be read:

```sh
sudo systemctl stop duydas-server
sudo -u postgres dropdb duydas
sudo -u postgres createdb --owner=duydas --encoding=UTF8 --template=template0 duydas
sudo -u postgres pg_restore --exit-on-error --dbname=duydas < duydas-2026-12-31-0400.dump
```

Then start the server. It notices that the database is a restored one, and the apps load their channels anew. It also notices a recovery to a point in time. But if you put back the files of the whole database as they were, such as with a snapshot of the machine or a plain `pg_basebackup`, or only rows into tables that are there, it cannot notice that. Then run this before you start it:

```sh
sudo -u duydas /usr/local/bin/duydas-server --settings /etc/duydas/server.conf restored
```

After any restored backup ([ADR 0083](adr/0083-restored-backups.md)):

- Messages from after the backup are gone, on the apps' side too. So are uploads that were not finished.
- Whoever used the app for a while since the backup has to sign in again, and loses messages that were not sent yet.
- Passwords, members of channels, roles, sessions and invites are as they were then. If you changed a password because someone else knew it, took someone out of a channel, banned someone, or took a role or an invite back, do it again before you start the server for everyone. Messages that were deleted since the backup are there again too, with their text and for everyone, and have to be deleted again.
- Codes from authenticator apps are as they were then too. Whoever turned them on since needs none, and has to turn them on again. For whoever turned them off, or set them up on another phone, the old app is asked for again; `user drop-authenticator` helps. Recovery codes that were used since are good again.
- Look at `role list` too. After a backup from before there were roles, everyone may write.

## Not there yet

- Releases, packages and container images to download.
- An address to ask whether the server is well, and figures on how it does.
- Rights that differ from channel to channel, and deleting accounts or channels.
