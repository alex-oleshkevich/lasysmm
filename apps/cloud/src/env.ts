export interface Env {
  DB: D1Database;
  FILES: R2Bucket;
  SIGNUPS: RateLimit;
  REQUESTS: RateLimit;
  PUBLIC_URL: string;
  META_APP_ID: string;
  META_APP_SECRET: string;
  META_CONFIG_ID: string;
  TOKEN_KEY: string;
  GRAPH_URL: string;
  DIALOG_URL: string;
  USER_BYTES: string;
  ALL_BYTES: string;
  CALLS_PER_RUN: string;
  LEASE_SECONDS: string;
  SETTLE_SECONDS: string;
  RETRY_SECONDS: string;
}

export const now = () => Math.floor(Date.now() / 1000);
