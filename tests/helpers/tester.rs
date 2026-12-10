use std::fmt::Debug;
use anyhow::Result;
use async_trait::async_trait;
use runr::http_client::RunrClient;
use std::path::Path;
use std::time::Duration;

pub type SupervisorResult<T> = anyhow::Result<T>;

#[async_trait]
pub trait SupervisorTester: Send + Sync + Debug {
    /// Запустить супервизор в базовом режиме
    async fn start(&mut self) -> Result<()>;

    /// Запустить супервизор с поддержкой syslog
    async fn start_with_syslog(&mut self, config_content: &str) -> Result<()>;

    /// Остановить супервизор и выполнить очистку
    async fn stop(&mut self) -> Result<()>;

    /// Получить HTTP-клиент для взаимодействия с API
    fn get_client(&self) -> &RunrClient;

    /// Записать unit-файл конфигурации
    fn write_unit(&self, name: &str, content: &str);

    /// Обновить список юнитов после изменений
    async fn refresh_units(&self) -> Result<()>;

    /// Обновить список юнитов, не считая ошибкой невалидные unit-файлы:
    /// `daemon-reload` сообщает об отказе такого файла через ошибку действия.
    async fn refresh_units_ignoring_config_errors(&self) -> Result<()> {
        let ack = self.get_client().reload_units().await?;
        let _ = self.get_client().wait_action(&ack.action_id).await;
        Ok(())
    }

    /// Проверить состояние сервиса с таймаутом
    async fn wait_for_service_state(
        &self,
        name: &str,
        expected_state: &str,
        timeout: Duration,
    ) -> Result<()>;

    /// Проверить существование артефакта (файла/директории)
    fn artifact_exists(&self, path: &str) -> bool;
    
    /// Удалить артефакт
    fn artifact_delete(&self, path: &str);

    /// Записать содержимое артефакта
    fn artifact_write(&self, path: &str, content: &str) -> Result<()>;

    /// Прочитать содержимое артефакта
    fn artifact_read(&self, path: &str) -> Result<String>;

    /// Перечислить файлы в директории артефактов
    async fn artifact_ls(&self, path: &str) -> Result<Vec<String>>;

    /// Удалить юнит
    fn remove_unit(&self, name: &str);

    /// Проверить наличие юнита
    async fn is_unit_present(&self, name: &str) -> Result<bool>;

    /// Получить путь к сокету syslog для отправки сообщений
    fn syslog_socket_path(&self) -> Option<&Path>;

    /// Получить директорию логов по умолчанию для syslog
    fn syslog_default_dir(&self) -> Option<&Path>;

    /// Получить директорию логов для конкретного приложения
    fn syslog_app_dir(&self, app_name: &str) -> Option<&Path>;

    /// Получить собранные логи супервизора
    fn get_output(&self) -> String;

    /// Получить директорию с cgroups
    fn get_cgroup_dir(&self) -> &Path;
    
    /// Получить адрес http-listen-api
    fn get_http_listen_api(&self) -> &str;
    
    /// Получить директорию procs
    fn get_proc_dir(&self) -> &Path;

    /// Получить директорию логов (для RUNR_LOG_DIR)
    fn get_log_dir(&self) -> &Path;

    /// Получить PID процесса супервизора
    fn get_pid(&self) -> Option<u32>;

    /// Найти зомби-процессы по имени команды
    fn find_zombies(&self, cmd: &str) -> Vec<i32>;

    /// Отправить сообщение в syslog
    async fn send_syslog_message(&self, message: &str) -> Result<()>;

    /// Принудительно завершить процесс супервизора
    async fn kill(&mut self) -> Result<()>;
}
