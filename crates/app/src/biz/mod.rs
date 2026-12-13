//! Бизнес-слой приложения: чистое состояние и правила без единого
//! GUI-типа. Граница проверяется grep'ом (см. отчёт по разрезу):
//! в этом каталоге нет GUI-, оконных и хэндловых типов; GUI-сторона
//! (`window.rs`, `ui*.rs`, impl-блоки) переводит ввод в вызовы сюда и
//! исполняет возвращаемые значения (скролл, фокус, открытие окон).

pub(crate) mod dialogs;
pub(crate) mod job;
pub(crate) mod meter;
pub(crate) mod ops;
pub(crate) mod panel;
pub(crate) mod state;
