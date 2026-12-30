FROM ubuntu:26.04
WORKDIR /globe
COPY scripts/cloud-setup.sh scripts/
RUN DEBIAN_FRONTEND=noninteractive scripts/cloud-setup.sh --image

# The tests make files unreadable and directories unwritable.
USER ubuntu
ENV HOME=/home/ubuntu CARGO_TARGET_DIR=/home/ubuntu/target
CMD ["scripts/check.sh"]
