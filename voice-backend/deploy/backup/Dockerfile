# Nightly database backup: pg_dump to ./backups, optionally copied to S3.
FROM alpine:3.22
RUN apk add --no-cache postgresql17-client minio-client tzdata bash coreutils
COPY backup.sh /usr/local/bin/backup.sh
ENTRYPOINT ["/usr/local/bin/backup.sh"]
