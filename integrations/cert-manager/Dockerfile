FROM --platform=$BUILDPLATFORM docker.io/library/golang:1.27.5-bookworm AS build

ARG TARGETOS
ARG TARGETARCH

WORKDIR /src

COPY go.mod go.sum ./
RUN go mod download

COPY main.go ./
COPY solver ./solver

RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH go build -trimpath -ldflags="-s -w" -o /out/webhook .

FROM gcr.io/distroless/static-debian12:nonroot

COPY --from=build /out/webhook /usr/local/bin/webhook

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/webhook"]
