# IDA Instagram-Storys – holt Storys ausgewählter Personen für IDA Chats (instagrapi, ohne „gesehen“). Sitzung, Storys und Dateien
# liegen im Volume /data (session.json, igstories.db, media/).   docker build -f igstories/Dockerfile .
FROM python:3.12-slim

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1

RUN apt-get update && apt-get install -y --no-install-recommends tini && rm -rf /var/lib/apt/lists/*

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
