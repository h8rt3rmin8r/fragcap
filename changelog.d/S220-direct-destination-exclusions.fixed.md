<!-- spec-impact: 17.2.1, 26.3 -->
Deep Capture now honors `--proxy-bypass` on direct client sockets. Matching IP, port and network rules keep the original route. Direct plans reject hostname rules before launch because a socket cannot verify a hostname. Session evidence separates observed exclusions and reinjection failures from proxy activity.
