pub mod command;
pub mod config;
pub mod context_key;
pub mod fuzzy;
pub mod history;
pub mod instance;
pub mod jsonc;
pub mod keybinding;
pub mod manifest;
pub mod pipe;
pub mod session;
pub mod paths;
pub mod variables;
pub mod wake;
pub mod workspace;

pub use command::{CommandDescriptor, CommandError, CommandRegistry};
pub use config::{ConfigTarget, ConfigurationService};
pub use context_key::{ContextKeyService, ContextValue};
pub use fuzzy::{
    FuzzyMatchSpan, FuzzyScore, ItemFuzzyScore, LABEL_PREFIX_SCORE_THRESHOLD,
    LABEL_SCORE_THRESHOLD, NO_MATCH, PATH_IDENTITY_SCORE, positions_to_spans, score_fuzzy,
    score_item_fuzzy,
};
pub use jsonc::{
    append_jsonc_array_element, parse_jsonc, remove_jsonc_array_element,
    remove_jsonc_array_element_property, remove_jsonc_property, set_jsonc_array_element_property,
    set_jsonc_property, strip_jsonc,
};
pub use keybinding::{EffectiveKeybinding, KeyChord, KeybindingRule, KeybindingService, KeymatchResult, Keystroke};
