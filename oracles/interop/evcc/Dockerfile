# evcc's Modbus client, at the commit in go.mod, as one static binary.
FROM golang:1.27-alpine@sha256:8a75a689dd0c842764e6df05ff6d8a06fd2c2824f3668352f747bef28e6b39fa AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download github.com/evcc-io/evcc
COPY main.go ./
RUN CGO_ENABLED=0 go build -trimpath -o /client .

FROM scratch
COPY --from=build /client /client
ENTRYPOINT ["/client"]
