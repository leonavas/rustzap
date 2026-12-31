CREATE TABLE waport_device (
	id                 INTEGER PRIMARY KEY CHECK (id = 1),
	jid                TEXT    NOT NULL,
	lid                TEXT,
	registration_id    INTEGER NOT NULL,
	noise_key          BLOB    NOT NULL CHECK (length(noise_key) = 32),
	identity_key       BLOB    NOT NULL CHECK (length(identity_key) = 32),
	signed_prekey      BLOB    NOT NULL CHECK (length(signed_prekey) = 32),
	signed_prekey_id   INTEGER NOT NULL,
	signed_prekey_sig  BLOB    NOT NULL CHECK (length(signed_prekey_sig) = 64),
	adv_secret         BLOB    NOT NULL,
	account            BLOB    NOT NULL,
	platform           TEXT    NOT NULL,
	business_name      TEXT    NOT NULL,
	push_name          TEXT    NOT NULL,
	lid_migration_ts   INTEGER NOT NULL,
	meta_nonce         TEXT    NOT NULL,
	nct_salt           BLOB
);

CREATE TABLE waport_identity (
	address TEXT PRIMARY KEY,
	key     BLOB NOT NULL CHECK (length(key) = 32)
) WITHOUT ROWID;

CREATE TABLE waport_session (
	address TEXT PRIMARY KEY,
	data    BLOB NOT NULL
);

CREATE TABLE waport_prekey (
	id       INTEGER PRIMARY KEY,
	key      BLOB    NOT NULL CHECK (length(key) = 32),
	uploaded INTEGER NOT NULL
);

CREATE TABLE waport_sender_key (
	chat   TEXT NOT NULL,
	sender TEXT NOT NULL,
	data   BLOB NOT NULL,
	PRIMARY KEY (chat, sender)
);

CREATE TABLE waport_app_state_key (
	id          BLOB    PRIMARY KEY,
	data        BLOB    NOT NULL,
	fingerprint BLOB    NOT NULL,
	timestamp   INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE waport_app_state_version (
	name    TEXT    PRIMARY KEY,
	version INTEGER NOT NULL,
	hash    BLOB    NOT NULL CHECK (length(hash) = 128)
) WITHOUT ROWID;

CREATE TABLE waport_app_state_mac (
	name      TEXT    NOT NULL,
	index_mac BLOB    NOT NULL CHECK (length(index_mac) = 32),
	version   INTEGER NOT NULL,
	value_mac BLOB    NOT NULL CHECK (length(value_mac) = 32),
	PRIMARY KEY (name, index_mac, version)
) WITHOUT ROWID;

CREATE TABLE waport_contact (
	jid            TEXT PRIMARY KEY,
	first_name     TEXT,
	full_name      TEXT,
	push_name      TEXT,
	business_name  TEXT,
	redacted_phone TEXT
) WITHOUT ROWID;

CREATE TABLE waport_chat_setting (
	jid            TEXT    PRIMARY KEY,
	muted_until    INTEGER NOT NULL DEFAULT 0,
	pinned         INTEGER NOT NULL DEFAULT 0,
	archived       INTEGER NOT NULL DEFAULT 0,
	root_secret_id TEXT    NOT NULL DEFAULT ''
) WITHOUT ROWID;

CREATE TABLE waport_message_secret (
	message_id TEXT NOT NULL,
	chat       TEXT NOT NULL,
	sender     TEXT NOT NULL,
	key        BLOB NOT NULL,
	PRIMARY KEY (message_id, chat, sender)
) WITHOUT ROWID;

CREATE TABLE waport_privacy_token (
	jid              TEXT    PRIMARY KEY,
	token            BLOB    NOT NULL,
	timestamp        INTEGER NOT NULL,
	sender_timestamp INTEGER
) WITHOUT ROWID;
CREATE INDEX waport_privacy_token_age ON waport_privacy_token (timestamp);

CREATE TABLE waport_lid_map (
	lid TEXT PRIMARY KEY,
	pn  TEXT NOT NULL UNIQUE
) WITHOUT ROWID;

CREATE TABLE waport_decrypted (
	hash      BLOB    PRIMARY KEY CHECK (length(hash) = 32),
	plaintext BLOB,
	server_ts INTEGER NOT NULL,
	insert_ts INTEGER NOT NULL
);
CREATE INDEX waport_decrypted_age ON waport_decrypted (insert_ts);

CREATE TABLE waport_sent (
	chat       TEXT    NOT NULL,
	message_id TEXT    NOT NULL,
	plaintext  BLOB    NOT NULL,
	timestamp  INTEGER NOT NULL,
	PRIMARY KEY (chat, message_id)
);
CREATE INDEX waport_sent_age ON waport_sent (timestamp);

CREATE TABLE waport_meta (
	key   TEXT PRIMARY KEY,
	value INTEGER NOT NULL
) WITHOUT ROWID;
