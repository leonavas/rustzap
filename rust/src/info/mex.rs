// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;

use super::{Error, Event, child_text};
use crate::appstate::json::{Invalid, Reader, write_string};
use crate::binary::{Jid, Node};
use crate::client::Query;
use crate::{Client, Error as AnyError, Result};

const SET_TEXT_STATUS: &str = "9152604461510864";
const GET_TEXT_STATUS: &str = "24072923595647473";

/// The `about` text that phones show and edit.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TextStatus {
    pub text: String,
    pub emoji: String,
    /// Seconds from `updated_at`; -1 or `None` does not expire.
    pub duration: Option<i64>,
    pub updated_at: i64,
}

impl From<Invalid> for AnyError {
    fn from(_: Invalid) -> Self {
        Self::MissingElement("valid JSON")
    }
}

/// The `data` of an answer without errors.
fn parse_answer(json: &[u8]) -> Result<Vec<u8>> {
    let mut data: &[u8] = b"null";
    let mut failed = None;
    let mut reader = Reader::new(json);
    reader.object(|reader, key| match key {
        "data" => {
            data = reader.raw()?;
            Ok(())
        }
        "errors" if reader.peek() == Some(b'[') => reader.array(|reader| {
            let code = error_code(reader)?;
            failed.get_or_insert(code);
            Ok(())
        }),
        _ => reader.skip(),
    })?;
    reader.end()?;
    match failed {
        Some(code) => Err(Error::Mex(code).into()),
        None => Ok(data.to_vec()),
    }
}

fn error_code(reader: &mut Reader<'_>) -> Result<i64, Invalid> {
    let mut code = 0;
    if reader.peek() != Some(b'{') {
        reader.skip()?;
        return Ok(code);
    }
    reader.object(|reader, key| {
        if key != "extensions" || reader.peek() != Some(b'{') {
            return reader.skip();
        }
        reader.object(|reader, key| {
            if key != "error_code" {
                return reader.skip();
            }
            code = reader.number()?.unwrap_or(0);
            Ok(())
        })
    })?;
    Ok(code)
}

fn parse_text_status(data: &[u8]) -> Result<Option<TextStatus>> {
    let mut found = None;
    let mut reader = Reader::new(data);
    if reader.peek() != Some(b'{') {
        return Ok(None);
    }
    reader.object(|reader, key| {
        if key != "xwa2_text_status_list" || reader.peek() != Some(b'[') {
            return reader.skip();
        }
        reader.array(|reader| {
            if found.is_some() || reader.peek() != Some(b'{') {
                return reader.skip();
            }
            found = Some(text_status(reader)?);
            Ok(())
        })
    })?;
    Ok(found)
}

fn text_status(reader: &mut Reader<'_>) -> Result<TextStatus, Invalid> {
    let mut status = TextStatus::default();
    reader.object(|reader, key| {
        match key {
            "text" => status.text = reader.text()?.unwrap_or_default(),
            "ephemeral_duration_sec" => status.duration = reader.number()?,
            "last_update_time" => status.updated_at = reader.number()?.unwrap_or(0),
            "emoji" if reader.peek() == Some(b'{') => reader.object(|reader, key| {
                if key != "content" {
                    return reader.skip();
                }
                status.emoji = reader.text()?.unwrap_or_default();
                Ok(())
            })?,
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(status)
}

pub(super) fn about_notification(client: &Arc<Client>, node: &Node) -> bool {
    let mut attrs = node.attrs.reader();
    let (jid, timestamp) = (attrs.jid("from"), attrs.opt_int("t").unwrap_or(0));
    let (Some(jid), Some(_)) = (jid, node.child("set")) else {
        log::debug!("ignored a status notification: {node:?}");
        return true;
    };
    client.dispatch(&Event::About { jid, text: child_text(node, "set"), timestamp }.into())
}

impl Client {
    /// Runs a MEX (GraphQL) query; `variables` and the answer are JSON.
    pub fn send_mex_iq(&self, query_id: &str, variables: &str) -> Result<Vec<u8>> {
        let payload = format!("{{\"variables\":{variables}}}").into_bytes();
        let query = Node::new("query").attr("query_id", query_id.to_owned()).content(payload);
        let answer = self.send_iq(Query::get("w:mex", Jid::server_jid()).content(query))?;
        let result = answer.child("result").ok_or(AnyError::MissingElement("result"))?;
        if result.attrs.text("format") == Some("argo") {
            return Err(Error::UnsupportedFormat.into());
        }
        parse_answer(result.bytes().ok_or(AnyError::MissingElement("result content"))?)
    }

    /// `None` when the server has no such text. `UserInfo::status` has the older one.
    pub fn text_status(&self, user: &Jid) -> Result<Option<TextStatus>> {
        let mut variables = String::from("{\"input\":[{\"jid\":");
        write_string(&mut variables, &user.to_non_ad().to_string());
        variables.push_str("}]}");
        parse_text_status(&self.send_mex_iq(GET_TEXT_STATUS, &variables)?)
    }

    /// Changes the own `about`: the text status, and the older status that some clients still read.
    /// The first one decides if it worked.
    pub fn set_about(&self, text: &str) -> Result<()> {
        // -1 does not expire. The server refuses 0.
        let mut variables = String::from("{\"input\":{\"ephemeral_duration_sec\":-1,\"text\":");
        write_string(&mut variables, text);
        variables.push_str("}}");
        self.send_mex_iq(SET_TEXT_STATUS, &variables)?;
        let status = Node::new("status").content(text.as_bytes());
        if let Err(error) = self.send_iq(Query::set("status", Jid::server_jid()).content(status)) {
            log::warn!("the older status text was not changed: {error}");
        }
        Ok(())
    }
}

debug_only! {
    TextStatus { duration, updated_at }
}
