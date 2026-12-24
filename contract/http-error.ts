export interface HttpErrorResponse {
  success: false;
  error: string;
  errorCode: string;
  retryable: boolean;
  details?: string;
}

