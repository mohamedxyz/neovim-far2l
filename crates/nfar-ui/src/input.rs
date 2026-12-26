use nfar_core::KeyEvent;

/// Single-line editor used by the command line and dialogs.
#[derive(Debug, Clone, Default)]
pub struct InputLine {}

impl InputLine {
    pub fn new(_text: &str) -> Self {
        todo!()
    }
    pub fn text(&self) -> &str {
        todo!()
    }
    pub fn clear(&mut self) {
        todo!()
    }
    pub fn insert(&mut self, _text: &str) {
        todo!()
    }
    /// Returns false if the key means nothing to a text field.
    pub fn key(&mut self, _key: KeyEvent) -> bool {
        todo!()
    }
}
