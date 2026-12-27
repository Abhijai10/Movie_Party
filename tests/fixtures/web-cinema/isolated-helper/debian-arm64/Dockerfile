# Development-only. Not a production service, not built by app CI.
# Requires an already-cached reviewed base and a separately approved
# read-only staging context containing exactly the verified package inputs.
FROM node@sha256:6c74791e557ce11fc957704f6d4fe134a7bc8d6f5ca4403205b2966bd488f6b3
COPY plan.json verify-staged.mjs /opt/movie-party-owned-build/
RUN --network=none --mount=type=bind,source=debs,target=/payload,readonly \
    /usr/local/bin/node /opt/movie-party-owned-build/verify-staged.mjs --offline-stage && \
    DEBIAN_FRONTEND=noninteractive apt-get -y --no-download --no-install-recommends install /payload/*.deb && \
    test -x /usr/lib/chromium/chromium-headless-shell && \
    test -x /usr/local/bin/node
ENV HOME=/tmp XDG_CONFIG_HOME=/tmp XDG_CACHE_HOME=/tmp
USER 1001:1001
# This recipe deliberately cannot activate the app or production renderer.
ENTRYPOINT ["/usr/local/bin/node"]
CMD ["-e", "console.error('Owned guest only. Runtime review and explicit scoped invocation required.'); process.exitCode=1;"]
