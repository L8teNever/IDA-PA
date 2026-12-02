# IDA Instagram-Storys – holt Storys ausgewählter Personen für IDA Chats (instagrapi, ohne „gesehen“). Sitzung, Storys und Dateien
# liegen im Volume /data (session.json, igstories.db, media/).   docker build -f igstories/Dockerfile .
FROM python:3.12-slim

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1

RUN apt-get update && apt-get install -y --no-install-recommends tini && rm -rf /var/lib/apt/lists/*

# wireproxy: WireGuard ohne Root/NET_ADMIN, nach innen ein SOCKS5-Proxy – für das VPN-Profil nach Hause (Einstellungen → Instagram)
ARG TARGETARCH=amd64
ARG WIREPROXY_VERSION=v1.1.3
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) sum=e88c1d090740373fc606c1bafd81d9a5eadc642cce5667616e20e9d7a444f51c ;; \
      arm64) sum=370e00bd2167960d1ecd1c3c1439715bbaa94a0a110a2040468670c9af6021b6 ;; \
      *) echo "wireproxy: Architektur $TARGETARCH nicht vorgesehen" >&2; exit 1 ;; \
    esac; \
    python -c "import urllib.request,sys; urllib.request.urlretrieve(sys.argv[1], '/tmp/wp.tgz')" \
      "https://github.com/whyvl/wireproxy/releases/download/${WIREPROXY_VERSION}/wireproxy_linux_${TARGETARCH}.tar.gz"; \
    echo "$sum  /tmp/wp.tgz" | sha256sum -c -; \
    tar -xzf /tmp/wp.tgz -C /usr/local/bin wireproxy; chmod 755 /usr/local/bin/wireproxy; rm /tmp/wp.tgz; \
    wireproxy --version

WORKDIR /app/igstories
COPY igstories/requirements.txt ./
RUN pip install -r requirements.txt

COPY igstories/ /app/igstories/
RUN rm -rf /app/igstories/tests

RUN useradd --create-home --uid 1000 ida && mkdir -p /data && chown -R ida:ida /app /data
USER ida
VOLUME /data
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD python -c "import urllib.request,sys; sys.exit(0 if urllib.request.urlopen('http://127.0.0.1:8000/api/v1/health').status==200 else 1)"

ENTRYPOINT ["tini", "--"]
CMD ["uvicorn", "app.main:app", "--host", "0.0.0.0", "--port", "8000"]
