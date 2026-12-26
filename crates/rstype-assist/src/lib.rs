//! RsType 内置智能助手模块（AM-01 / AM-02 / AM-03 / AM-04 后端）。
//!
//! 内置官方模块，默认全部关闭：语音转文字为本地离线识别（外部本地识别器 + 离线导入模型，录音不上传）；
//! 翻译（输入框/候选条「译」模式）与 AI 润色（仅语音转文字后的整理，开关打开后每次识别完成自动触发）
//! 共用 BYOK（OpenAI 兼容端点，0600 配置）；不做 AI 问答/聊天。

pub mod byok;
pub mod json;
pub mod local_translate;
pub mod model_catalog;
pub mod model_store;
pub mod runtime;
pub mod service;
pub mod voice;

pub use byok::{ByokConfig, mask_key};
pub use voice::{RecorderSession, VoiceConfig, VoiceResult};
pub use local_translate::LocalTranslateConfig;
pub use service::{
    auto_polish_voice_transcript, chat_completion, curl_bin, disable_module, enable_module,
    module_statuses, module_statuses_with, polish, translate, translate_with, Module, ModuleStatus,
    MAX_INPUT_CHARS,
};
