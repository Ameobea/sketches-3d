FROM node:24-slim AS deps
WORKDIR /app

# `stubs/` must land before install: package.json resolves sharp to `file:./stubs/sharp`.
COPY package.json yarn.lock ./
COPY stubs ./stubs
RUN yarn install --frozen-lockfile

FROM deps AS builder

ARG GIT_HEAD=unknown
ENV GIT_HEAD=$GIT_HEAD
COPY . /app

# adapter-node's `precompress` brotli/gzips ~90MB of output on libuv's threadpool, which
# defaults to 4 threads and dominates build wall-clock.
RUN UV_THREADPOOL_SIZE=$(nproc) yarn run build

FROM node:24-slim AS prod-deps

WORKDIR /app
ENV NODE_ENV=production

COPY package.json yarn.lock ./
COPY stubs ./stubs
RUN yarn install --frozen-lockfile --production=true --ignore-scripts && yarn cache clean \
  && rm -rf node_modules/n8ao/example* node_modules/@types node_modules/three/src \
  && find node_modules -type f \( -name '*.map' -o -name '*.d.ts' -o -name '*.d.cts' -o -name '*.d.mts' \) -delete

FROM node:24-slim

WORKDIR /app
# Runtime level loading reads JSON/geo assets directly from disk.
ENV NODE_ENV=production
ENV LEVELS_DIR=/app/src/levels
ENV ASSETS_DIR=/app/src/assets
# Ordered least- to most-frequently changing: a layer is re-sent on deploy whenever any layer
# beneath it changes.
COPY --from=prod-deps /app/node_modules node_modules/
COPY package.json .
# `node_modules/manifold-3d` is a symlink into here.
COPY --from=builder /app/src/viz/wasmComp/manifold src/viz/wasmComp/manifold/
COPY --from=builder /app/src/assets src/assets/
COPY --from=builder /app/src/levels src/levels/
COPY --from=builder /app/build build/

CMD BODY_SIZE_LIMIT="500M" node ./build/index.js
