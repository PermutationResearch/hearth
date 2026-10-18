# d3, vendored for agent pages

`d3.v7.9.0.min.js` is `dist/d3.min.js` from the npm package `d3@7.9.0` (ISC, see
`LICENSE`), unchanged. The tarball matched npm's published integrity
`sha512-e1U46jVP+w7Iut8Jt8ri1YsPOvFpg46k+K8TpCb0P+zjCkjkPnV7WzfDJzMHy1LnA+wj5pLT1wjO901gLXeEhA==`;
the file's SHA-256 is `f2094bbf6141b359722c4fe454eb6c4b0f0e42cc10cc7af921fc158fceb86539`.

Pages agents show cannot reach the network (docs/plans/console-c2-chat.md
C2-D3), so they cannot load chart libraries from a CDN as T3 Code's do. A page
that writes `<script src="hearth:d3"></script>` gets this file inlined in its
place when it is served (C2-D7).
