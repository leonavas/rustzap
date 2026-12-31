// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct LIDMigrationMappingSyncPayload {
        1 => pn_to_lid_mappings: Vec<LIDMigrationMapping>,
        2 => chat_db_migration_timestamp: Option<u64>,
    }
}

message! {
    pub struct LIDMigrationMapping {
        1 => pn: Option<u64>,
        2 => assigned_lid: Option<u64>,
    }
}
