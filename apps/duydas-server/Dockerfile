# The server in a container (ADR 0084). From the repository's root:
#
#     docker build -f apps/duydas-server/Dockerfile -t duydas-server .

FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p duydas-server
RUN cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
# The authorities that a database's certificate can be from.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY LICENSE NOTICE /usr/share/doc/duydas-server/
COPY crates/duydas-sys/vendor/mbedtls/LICENSE /usr/share/doc/duydas-server/LICENSE-mbedtls
COPY crates/duydas-sys/vendor/libsodium/LICENSE /usr/share/doc/duydas-server/LICENSE-libsodium
COPY --from=build /COPYRIGHT-library.html /usr/share/doc/duydas-server/COPYRIGHT-rust.html
COPY --from=build /usr/share/doc/ca-certificates/copyright /usr/share/doc/ca-certificates/
COPY --from=build /src/target/release/duydas-server /usr/local/bin/
# It is nobody that the system knows, and nothing here belongs to it.
USER 10001:10001
ENV DUYDAS_LISTEN=0.0.0.0:8080
EXPOSE 8080 3478/udp
ENTRYPOINT ["duydas-server"]
CMD ["serve"]
