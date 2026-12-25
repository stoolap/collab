# A collab group in a container. Collab Desktop builds this image. The build
# context holds one file: the Linux `collab` of the same release, verified.
FROM debian:trixie-slim

# The user on the computer: a file that an agent writes in the project's folder
# belongs to that user. The base image can already use the id (-o).
ARG UID=1000
ARG GID=1000

# The tools that most projects need to build. Members have no root here: they
# install languages and provider tools in their home, which is a volume.
# Collab Desktop checks each new container with the unshare of util-linux.
# Git keeps the records of worktrees that this container cannot see.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential ca-certificates curl file git jq less patch pkg-config \
      procps python3 python3-venv ripgrep unzip util-linux xz-utils zip \
 && rm -rf /var/lib/apt/lists/* \
 && git config --system gc.worktreePruneExpire never \
 && git config --system safe.directory '/work/*' \
 && groupadd -o -g "$GID" collab \
 && useradd -o -u "$UID" -g collab -m -d /home/collab -s /bin/bash collab

# Outside the home: a new image brings a new collab.
COPY collab /usr/local/bin/collab

ENV COLLAB_CONTAINER=1 LANG=C.UTF-8
ENV PATH=$PATH:/home/collab/.local/bin:/home/collab/.cargo/bin
USER collab
WORKDIR /work
CMD ["/usr/local/bin/collab", "web", "serve"]
