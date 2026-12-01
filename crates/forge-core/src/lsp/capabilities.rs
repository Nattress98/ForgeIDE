//! Client capabilities and semantic-token helpers.

use serde_json::{Value, json};

/// Standard LSP semantic token types (LSP 3.17 predefined set).
pub const STANDARD_TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
];

/// Standard LSP semantic token modifiers.
pub const STANDARD_TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "deprecated",
    "abstract",
    "async",
    "modification",
    "documentation",
    "defaultLibrary",
];

/// A realistic set of client capabilities for a full-featured editor client.
/// Language-agnostic; callers may tweak the returned value before
/// `initialize`.
pub fn default_client_capabilities() -> Value {
    let markup = json!(["markdown", "plaintext"]);
    json!({
        "general": {
            "positionEncodings": ["utf-16"],
            "markdown": { "parser": "marked" }
        },
        "workspace": {
            "applyEdit": true,
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": ["create", "rename", "delete"],
                "failureHandling": "textOnlyTransactional"
            },
            "didChangeConfiguration": { "dynamicRegistration": true },
            "didChangeWatchedFiles": {
                "dynamicRegistration": true,
                "relativePatternSupport": true
            },
            "symbol": { "dynamicRegistration": true },
            "executeCommand": { "dynamicRegistration": true },
            "configuration": true,
            "workspaceFolders": true,
            "semanticTokens": { "refreshSupport": true },
            "inlayHint": { "refreshSupport": true },
            "diagnostics": { "refreshSupport": true }
        },
        "window": {
            "workDoneProgress": true,
            "showMessage": { "messageActionItem": { "additionalPropertiesSupport": true } }
        },
        "textDocument": {
            "synchronization": {
                "dynamicRegistration": true,
                "willSave": false,
                "willSaveWaitUntil": false,
                "didSave": true
            },
            "publishDiagnostics": {
                "relatedInformation": true,
                "tagSupport": { "valueSet": [1, 2] },
                "versionSupport": true,
                "codeDescriptionSupport": true,
                "dataSupport": true
            },
            "diagnostic": {
                "dynamicRegistration": true,
                "relatedDocumentSupport": true
            },
            "completion": {
                "dynamicRegistration": true,
                "contextSupport": true,
                "completionItem": {
                    "snippetSupport": true,
                    "commitCharactersSupport": true,
                    "documentationFormat": markup,
                    "deprecatedSupport": true,
                    "preselectSupport": true,
                    "insertReplaceSupport": true,
                    "labelDetailsSupport": true,
                    "tagSupport": { "valueSet": [1] },
                    "insertTextModeSupport": { "valueSet": [1, 2] },
                    "resolveSupport": {
                        "properties": [
                            "documentation",
                            "detail",
                            "additionalTextEdits",
                            "command",
                            "tooltip"
                        ]
                    }
                },
                "completionItemKind": { "valueSet": (1..=25).collect::<Vec<u32>>() },
                "completionList": {
                    "itemDefaults": ["commitCharacters", "editRange", "insertTextFormat", "insertTextMode", "data"]
                }
            },
            "hover": { "dynamicRegistration": true, "contentFormat": ["markdown", "plaintext"] },
            "signatureHelp": {
                "dynamicRegistration": true,
                "contextSupport": true,
                "signatureInformation": {
                    "documentationFormat": ["markdown", "plaintext"],
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true
                }
            },
            "declaration": { "dynamicRegistration": true, "linkSupport": true },
            "definition": { "dynamicRegistration": true, "linkSupport": true },
            "typeDefinition": { "dynamicRegistration": true, "linkSupport": true },
            "implementation": { "dynamicRegistration": true, "linkSupport": true },
            "references": { "dynamicRegistration": true },
            "documentHighlight": { "dynamicRegistration": true },
            "documentSymbol": {
                "dynamicRegistration": true,
                "hierarchicalDocumentSymbolSupport": true,
                "symbolKind": { "valueSet": (1..=26).collect::<Vec<u32>>() },
                "labelSupport": true
            },
            "codeAction": {
                "dynamicRegistration": true,
                "isPreferredSupport": true,
                "disabledSupport": true,
                "dataSupport": true,
                "honorsChangeAnnotations": false,
                "resolveSupport": { "properties": ["edit", "command"] },
                "codeActionLiteralSupport": {
                    "codeActionKind": {
                        "valueSet": [
                            "", "quickfix", "refactor", "refactor.extract",
                            "refactor.inline", "refactor.rewrite", "source",
                            "source.organizeImports", "source.fixAll"
                        ]
                    }
                }
            },
            "formatting": { "dynamicRegistration": true },
            "rangeFormatting": { "dynamicRegistration": true },
            "onTypeFormatting": { "dynamicRegistration": true },
            "rename": {
                "dynamicRegistration": true,
                "prepareSupport": true,
                "prepareSupportDefaultBehavior": 1
            },
            "foldingRange": { "dynamicRegistration": true, "lineFoldingOnly": true },
            "selectionRange": { "dynamicRegistration": true },
            "inlayHint": {
                "dynamicRegistration": true,
                "resolveSupport": { "properties": ["tooltip", "textEdits", "label.tooltip", "label.location", "label.command"] }
            },
            "semanticTokens": {
                "dynamicRegistration": true,
                "requests": { "range": true, "full": { "delta": true } },
                "tokenTypes": STANDARD_TOKEN_TYPES,
                "tokenModifiers": STANDARD_TOKEN_MODIFIERS,
                "formats": ["relative"],
                "overlappingTokenSupport": false,
                "multilineTokenSupport": false,
                "serverCancelSupport": true,
                "augmentsSyntaxTokens": true
            }
        }
    })
}

/// The semantic token legend reported by a server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SemanticTokensLegend {
    /// Token type names, indexed by the type field of each token.
    pub token_types: Vec<String>,
    /// Token modifier names, indexed by bit position.
    pub token_modifiers: Vec<String>,
}

impl SemanticTokensLegend {
    /// Parse a `legend` JSON object (`tokenTypes`, `tokenModifiers`).
    pub fn from_json(v: &Value) -> Option<Self> {
        let list = |k: &str| -> Option<Vec<String>> {
            v.get(k)?
                .as_array()?
                .iter()
                .map(|s| s.as_str().map(str::to_owned))
                .collect()
        };
        Some(Self {
            token_types: list("tokenTypes")?,
            token_modifiers: list("tokenModifiers")?,
        })
    }
}

/// One decoded semantic token with absolute, 0-based position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticToken {
    /// 0-based line.
    pub line: u32,
    /// 0-based start, in UTF-16 code units.
    pub start: u32,
    /// Length in UTF-16 code units.
    pub length: u32,
    /// Raw token type index.
    pub type_index: u32,
    /// Token type name (`"unknown"` if the index is outside the legend).
    pub token_type: String,
    /// Modifier names whose bits are set.
    pub modifiers: Vec<String>,
}

/// Decode LSP relative-encoded semantic token data (groups of five `u32`:
/// deltaLine, deltaStart, length, tokenType, tokenModifiers). A trailing
/// incomplete group is ignored.
pub fn decode_semantic_tokens(data: &[u32], legend: &SemanticTokensLegend) -> Vec<SemanticToken> {
    let mut out = Vec::with_capacity(data.len() / 5);
    let (mut line, mut start) = (0u32, 0u32);
    for g in data.as_chunks::<5>().0 {
        let (dl, ds, length, ty, mods) = (g[0], g[1], g[2], g[3], g[4]);
        if dl == 0 {
            start = start.saturating_add(ds);
        } else {
            line = line.saturating_add(dl);
            start = ds;
        }
        let modifiers = legend
            .token_modifiers
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < 32 && mods & (1 << i) != 0)
            .map(|(_, m)| m.clone())
            .collect();
        out.push(SemanticToken {
            line,
            start,
            length,
            type_index: ty,
            token_type: legend
                .token_types
                .get(ty as usize)
                .cloned()
                .unwrap_or_else(|| "unknown".into()),
            modifiers,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_shape() {
        let c = default_client_capabilities();
        let td = &c["textDocument"];
        assert_eq!(td["synchronization"]["didSave"], true);
        assert_eq!(td["completion"]["completionItem"]["snippetSupport"], true);
        assert_eq!(
            td["completion"]["completionItem"]["insertReplaceSupport"],
            true
        );
        assert_eq!(
            td["completion"]["completionItem"]["labelDetailsSupport"],
            true
        );
        assert!(td["completion"]["completionItem"]["resolveSupport"].is_object());
        assert_eq!(td["rename"]["prepareSupport"], true);
        assert!(td["codeAction"]["codeActionLiteralSupport"].is_object());
        assert!(td["codeAction"]["resolveSupport"].is_object());
        assert!(td["diagnostic"].is_object());
        assert!(td["publishDiagnostics"].is_object());
        assert!(td["inlayHint"].is_object());
        let st = &td["semanticTokens"];
        assert_eq!(st["requests"]["range"], true);
        assert_eq!(st["requests"]["full"]["delta"], true);
        assert_eq!(st["formats"], json!(["relative"]));
        assert_eq!(st["augmentsSyntaxTokens"], true);
        assert!(
            st["tokenTypes"]
                .as_array()
                .unwrap()
                .contains(&json!("class"))
        );
        assert!(
            st["tokenModifiers"]
                .as_array()
                .unwrap()
                .contains(&json!("static"))
        );
        let ws = &c["workspace"];
        assert_eq!(ws["didChangeWatchedFiles"]["dynamicRegistration"], true);
        assert_eq!(ws["configuration"], true);
        assert_eq!(ws["workspaceFolders"], true);
        assert_eq!(c["window"]["workDoneProgress"], true);
    }

    #[test]
    fn decode_tokens() {
        let legend = SemanticTokensLegend {
            token_types: vec!["namespace".into(), "class".into(), "method".into()],
            token_modifiers: vec!["declaration".into(), "static".into()],
        };
        // line 0: class@4 len3 [static]; same line: method@+5=9 len2;
        // line 2: namespace@1 len4 [declaration,static]
        let data = [0, 4, 3, 1, 0b10, 0, 5, 2, 2, 0, 2, 1, 4, 0, 0b11];
        let t = decode_semantic_tokens(&data, &legend);
        assert_eq!(t.len(), 3);
        assert_eq!((t[0].line, t[0].start, t[0].length), (0, 4, 3));
        assert_eq!(t[0].token_type, "class");
        assert_eq!(t[0].modifiers, vec!["static"]);
        assert_eq!((t[1].line, t[1].start), (0, 9));
        assert_eq!(t[1].token_type, "method");
        assert_eq!((t[2].line, t[2].start), (2, 1));
        assert_eq!(t[2].modifiers, vec!["declaration", "static"]);
        // trailing partial group ignored; unknown index tolerated
        assert_eq!(
            decode_semantic_tokens(&[0, 0, 1, 9, 0, 1, 2], &legend)[0].token_type,
            "unknown"
        );
        assert_eq!(
            decode_semantic_tokens(&[0, 0, 1, 9, 0, 1, 2], &legend).len(),
            1
        );
    }

    #[test]
    fn legend_parse() {
        let l = SemanticTokensLegend::from_json(&json!({"tokenTypes":["a"],"tokenModifiers":[]}))
            .unwrap();
        assert_eq!(l.token_types, vec!["a"]);
        assert!(SemanticTokensLegend::from_json(&json!({})).is_none());
    }
}
