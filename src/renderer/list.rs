use crate::renderer::{Renderer, RendererType};

pub fn new() -> RendererType {
    RendererType::List
}

pub async fn init(renderer: &mut Renderer) {}
