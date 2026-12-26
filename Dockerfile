# Calc's server as an image for pods (ARM Linux). See deploy/pods/README.md.
FROM ghcr.io/astral-sh/uv:0.9.28 AS uv

# Debian's version here and in the stages below changes together: a program built on a newer one doesn't start on an older one.
FROM rust:1-trixie AS rust
RUN rustup toolchain install 1.101.0 --profile minimal && rustup default 1.101.0

# The packages Calc needs, built apart from its own code: they take most of the time and rarely change.
FROM rust AS outline
WORKDIR /src
COPY . .
RUN mkdir /outline && cp --parents Cargo.toml Cargo.lock $(find crates -name Cargo.toml -o -name '*.rs') /outline \
  && find /outline -name '*.rs' -exec sh -c 'for f; do echo "fn main() { }" >"$f"; done' sh {} +

FROM rust AS packages
WORKDIR /src
COPY --from=outline /outline .
RUN cargo build --release --locked -p calc-api --bin calc-api --bin calc-preflight

FROM packages AS build
COPY . .
RUN find crates -name '*.rs' -exec touch {} + \
  && cargo build --release --locked -p calc-api --bin calc-api --bin calc-preflight \
  && install -D -t /out target/release/calc-api target/release/calc-preflight

# Python for the Numbers converter, with exactly the packages in runner/requirements.txt.
FROM debian:13-slim AS python
COPY --from=uv /uv /usr/local/bin/uv
COPY runner/requirements.txt /requirements.txt
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
  && export UV_PYTHON_INSTALL_DIR=/opt/python \
  && uv venv --python 3.14 /opt/runner-venv \
  && uv pip install --no-cache --python /opt/runner-venv/bin/python --requirement /requirements.txt

FROM debian:13-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates libreoffice-calc-nogui fonts-dejavu-core fonts-liberation \
  && rm -rf /var/lib/apt/lists/* /var/cache/debconf/*
# LibreOffice doesn't start for a user without a line in /etc/passwd.
RUN echo 'calc:x:65532:65532::/tmp:/usr/sbin/nologin' >>/etc/passwd && echo 'calc:x:65532:' >>/etc/group
COPY --from=python /opt/python /opt/python
COPY --from=python /opt/runner-venv /opt/runner-venv
COPY --from=build /out/calc-api /server
COPY --from=build /out/calc-preflight /calc-preflight
ENV CALC_BIND=0.0.0.0:8080 \
    CALC_LOG_FORMAT=json \
    CALC_CODE_SANDBOX=landlock \
    CALC_RUNNER_PYTHON=/opt/runner-venv/bin/python \
    CALC_RUNNER_LIBREOFFICE=/usr/bin/soffice \
    HOME=/tmp
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/server"]
CMD ["serve"]
