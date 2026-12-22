# Self-hosting

Not available yet. The server arrives in Phase 1. This guide will cover the supported topology (one `duydas-server` binary + PostgreSQL behind a TLS-terminating reverse proxy, or with TLS of its own), ports, certificates, backup and restore, upgrades, going back by restoring a backup, and version skew between clients and servers.

The database will have to be PostgreSQL 15 or later, with UTF-8 as its encoding and the password stored as SCRAM-SHA-256, which has been the default since version 14 (ADR 0064). A password that an older version stored as MD5 has to be set again. It has to be ASCII, and should be long and random. If the server is to reach the database with TLS, the database has to offer TLS 1.3 and have a certificate for its name.

The server will make and change its tables itself when it starts, in the schema `public` (ADR 0065). The simplest way to allow that is to make its user the owner of the database: since PostgreSQL 15, other users may not make tables there by default. It does not start if the database is from a newer version, and there is no way to undo a change. So stop the older server and make a backup before each upgrade. It opens 16 connections by default, which have to fit into PostgreSQL's `max_connections`.

On Windows, the server will need Windows 11 or Windows Server 2022, or later (ADR 0057).
