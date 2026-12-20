//! Fundação da sincronização P2P do atelier (v0.5.0).
//!
//! Este módulo agrupa identidade local do dispositivo (`device.toml`), autoria estruturada,
//! relógio lógico híbrido (HLC) persistido no SQLite e migração/backfill de fundação.

pub mod aplicador;
pub mod arquivos;
pub mod identidade;
pub mod log;
pub mod migracao;
pub mod quarentena;
pub mod simulador;
pub mod tradutor;

pub use aplicador::{ResultadoAplicacao, aplicar_op_remota};
pub use arquivos::{ChunkInfo, ManifestoDisco, RegrasIgnore, SyncArquivo};
pub use identidade::{Autor, DeviceLocal, Hlc};
pub use log::{ChaveLocal, SyncOp};
pub use quarentena::{MotivoQuarentena, PedidoAprovacaoQuarentena};
pub use tradutor::{ErroTraducao, ResTrad};
