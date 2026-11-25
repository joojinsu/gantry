export interface PlatformInfo {
  product_name: string;
  version: string;
  package_prefix: string;
  execution_mode: string;
  architecture_layers: string[];
  canonical_table_count: number;
  server_time_utc: string;
}

export interface AppliedMigrationInfo {
  version: number;
  name: string;
  checksum_sha256: string;
  applied_at: string;
}

export interface StorageStatus {
  driver: string;
  database_path: string;
  file_backed: boolean;
  journal_mode: string;
  foreign_keys_enabled: boolean;
  busy_timeout_ms: number;
  quick_check_ok: boolean;
  canonical_tables_expected: number;
  canonical_tables_present: number;
  missing_tables: string[];
  applied_migrations: AppliedMigrationInfo[];
  checked_at_utc: string;
}
