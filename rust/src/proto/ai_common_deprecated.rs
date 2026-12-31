// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct AIRichResponseSubMessage {
        3 => message_text: Option<String>,
        5 => code_metadata: Option<Box<AIRichResponseCodeMetadata>>,
    }
}

message! {
    pub struct AIRichResponseCodeMetadata {
        2 => code_blocks: Vec<AIRichResponseCodeMetadataAIRichResponseCodeBlock>,
    }
}

message! {
    pub struct AIRichResponseCodeMetadataAIRichResponseCodeBlock {
        2 => code_content: Option<String>,
    }
}
