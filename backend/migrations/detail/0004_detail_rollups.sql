-- FluxDNS v2 解析详情日分片轻量预聚合表（用于加速 1h/24h/7d/30d 面板统计报表）。

CREATE TABLE IF NOT EXISTS rollup_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    rollup_version INTEGER NOT NULL CHECK (rollup_version > 0),
    cursor_row_id INTEGER NOT NULL DEFAULT 0 CHECK (cursor_row_id >= 0),
    complete INTEGER NOT NULL DEFAULT 0 CHECK (complete IN (0, 1))
);

CREATE TABLE IF NOT EXISTS rollup_timeline_5m (
    bucket_5m_ms INTEGER PRIMARY KEY CHECK (bucket_5m_ms >= 0),
    cache_cnt INTEGER NOT NULL DEFAULT 0,
    opt_cnt INTEGER NOT NULL DEFAULT 0,
    up_cnt INTEGER NOT NULL DEFAULT 0,
    hosts_cnt INTEGER NOT NULL DEFAULT 0,
    other_cnt INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS rollup_hourly_summary (
    hour_ms INTEGER NOT NULL CHECK (hour_ms >= 0),
    source TEXT NOT NULL,
    cache_status TEXT NOT NULL,
    transport TEXT NOT NULL,
    cnt INTEGER NOT NULL DEFAULT 0,
    sum_resp_us INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (hour_ms, source, cache_status, transport)
);

CREATE TABLE IF NOT EXISTS rollup_hourly_dims (
    hour_ms INTEGER NOT NULL CHECK (hour_ms >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('rcode', 'qtype', 'upstream')),
    dim_key TEXT NOT NULL,
    cnt INTEGER NOT NULL DEFAULT 0,
    ok_cnt INTEGER NOT NULL DEFAULT 0,
    sum_us INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (hour_ms, kind, dim_key)
);

CREATE TABLE IF NOT EXISTS rollup_hourly_client (
    hour_ms INTEGER NOT NULL CHECK (hour_ms >= 0),
    matched_client_id TEXT NOT NULL,
    client_ip TEXT NOT NULL,
    cnt INTEGER NOT NULL DEFAULT 0,
    cache_cnt INTEGER NOT NULL DEFAULT 0,
    sum_resp_us INTEGER NOT NULL DEFAULT 0,
    has_udp INTEGER NOT NULL DEFAULT 0,
    has_tcp INTEGER NOT NULL DEFAULT 0,
    has_doh INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (hour_ms, matched_client_id, client_ip)
);

CREATE TABLE IF NOT EXISTS rollup_hourly_domain (
    hour_ms INTEGER NOT NULL CHECK (hour_ms >= 0),
    canonical_qname TEXT NOT NULL,
    cnt INTEGER NOT NULL DEFAULT 0,
    up_cnt INTEGER NOT NULL DEFAULT 0,
    err_cnt INTEGER NOT NULL DEFAULT 0,
    sum_resp_us INTEGER NOT NULL DEFAULT 0,
    sample_qtype INTEGER NOT NULL DEFAULT 1,
    sample_err_rcode INTEGER,
    PRIMARY KEY (hour_ms, canonical_qname)
);
