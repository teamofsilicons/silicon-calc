# Calc's server as an image for pods (ARM Linux). See deploy/pods/README.md.
FROM ghcr.io/astral-sh/uv:0.9.28 AS uv

FROM rust:1.98.0-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p calc-api --bin calc-api --bin calc-preflight \
  && install -D -t /out target/release/calc-api target/release/calc-preflight

# Python for the Numbers converter, with exactly the packages in runner/requirements.txt.
FROM debian:12-slim AS python
COPY --from=uv /uv /usr/local/bin/uv
COPY runner/requirements.txt /requirements.txt
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
  && export UV_PYTHON_INSTALL_DIR=/opt/python \
  && uv venv --python 3.14 /opt/runner-venv \
  && uv pip install --no-cache --python /opt/runner-venv/bin/python --requirement /requirements.txt

FROM debian:12-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates libreoffice-calc-nogui fonts-dejavu-core fonts-liberation \
  && rm -rf /var/lib/apt/lists/* /var/cache/debconf/*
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
