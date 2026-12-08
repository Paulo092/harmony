# Builds the AppImage with Docker instead of build-rootless.sh. From the
# repository root:
#   docker build -f packaging/appimage/Dockerfile --output dist .
# Result: dist/Harmony-<version>-x86_64.AppImage

FROM ubuntu:24.04 AS build
COPY . /src
RUN bash /src/packaging/appimage/build.sh

FROM scratch
COPY --from=build /out/ /
