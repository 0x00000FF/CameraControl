FROM alpine:3
RUN apk add --no-cache curl openssl socat
COPY deploy/cert.sh /usr/local/bin/
ENTRYPOINT ["cert.sh"]
CMD ["watch"]
