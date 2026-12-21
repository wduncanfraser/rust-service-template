# Idempotent OpenFGA provisioner.
FROM openfga/cli:v0.9.0 AS fga-cli

FROM alpine:3.25
RUN apk add --no-cache jq
COPY --from=fga-cli /fga /usr/local/bin/fga
COPY provision.sh /provision.sh
ENTRYPOINT ["/bin/sh", "/provision.sh"]
