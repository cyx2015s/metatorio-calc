use crate::id::*;
use std::fmt;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    Diagnostic(Box<crate::Diagnostic>),
    ProjectNotFound(ProjectId),
    FactoryNotFound {
        project: ProjectId,
        factory: FactoryId,
    },
    MechanicNotFound {
        project: ProjectId,
        scope: FactoryId,
        mechanic: MechanicId,
    },
    TargetNotFound(TargetId),
    TargetExpressionNotFound(TargetExpressionId),
    TargetTermNotFound(TargetTermId),
    ExternalInputNotFound(ExternalInputId),
    DuplicateId(&'static str),
    DuplicateExpressionFlow,
    SolveCancelled,
    UnsupportedMechanic,
    InvalidOperation(&'static str),
    InvalidValue(String),
    DataNotLoaded,
    DataLoad(String),
    ContextNotFound(String),
    Io(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(diagnostic) => fmt::Display::fmt(diagnostic, f),
            Self::ProjectNotFound(id) => write!(f, "找不到项目 {}", id.0),
            Self::FactoryNotFound { project, factory } => {
                write!(f, "项目 {} 里找不到工厂 {}", project.0, factory.0)
            }
            Self::MechanicNotFound {
                project,
                scope,
                mechanic,
            } => {
                write!(
                    f,
                    "项目 {} 的工厂 {} 里找不到机制 {}",
                    project.0, scope.0, mechanic.0
                )
            }
            Self::TargetNotFound(id) => write!(f, "找不到目标 {}", id.0),
            Self::TargetExpressionNotFound(id) => {
                write!(f, "找不到目标表达式 {}", id.0)
            }
            Self::TargetTermNotFound(id) => write!(f, "找不到目标项 {}", id.0),
            Self::ExternalInputNotFound(id) => write!(f, "找不到外部输入 {}", id.0),
            Self::DuplicateId(kind) => write!(f, "重复的{kind} id"),
            Self::SolveCancelled => f.write_str("求解已取消，计算未完成"),
            Self::DuplicateExpressionFlow => {
                f.write_str("同一目标表达式内不能重复使用同一种资源，请修改已有项的系数。")
            }
            Self::UnsupportedMechanic => f.write_str("不支持的机制种类"),
            Self::InvalidOperation(message) => f.write_str(message),
            Self::InvalidValue(message) => f.write_str(message),
            Self::DataNotLoaded => f.write_str("游戏数据尚未载入"),
            Self::DataLoad(message) => write!(f, "游戏数据载入失败：{message}"),
            Self::ContextNotFound(id) => write!(f, "游戏上下文 {id} 未载入"),
            Self::Io(message) => write!(f, "I/O 错误：{message}"),
        }
    }
}

impl std::error::Error for RuntimeError {}
