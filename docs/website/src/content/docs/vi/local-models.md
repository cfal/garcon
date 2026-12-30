---
title: "Mô hình cục bộ"
description: "Kết nối Ollama với Garcon, khám phá và lưu mô hình cục bộ, đồng thời xử lý khả năng kết nối endpoint từ trình thực thi đã chọn."
---

Garcon dùng mô hình cục bộ thông qua các nhà cung cấp API tương thích. Máy chủ mô hình phải kết nối được từ trình thực thi đang chạy tác nhân, vốn có thể khác với máy chạy bộ điều khiển hoặc trình duyệt.

## Chuẩn bị Ollama {#prepare-ollama}

Trên máy thực thi, hãy khởi động Ollama và tải một mô hình:

```sh
ollama pull llama3.1:8b
curl http://localhost:11434/api/tags
```

Lệnh thứ hai phải liệt kê các mô hình khả dụng. Cài và cấu hình Ollama một cách riêng biệt; việc gán nhà cung cấp Garcon không cài Ollama và không tải trọng số mô hình.

## Thêm nhà cung cấp {#add-the-provider}

1. Mở **Cài đặt > Máy chủ > Nhà cung cấp**.
2. Trong Nhà cung cấp tùy chỉnh, chọn Thêm nhà cung cấp, rồi chọn **Thêm Ollama** trong mục giao thức phù hợp.
3. Trong **Có thể dùng trên**, chọn các trình thực thi được phép dùng nhà cung cấp này. **Local** được chọn sẵn. Với thiết lập chỉ dùng từ xa, hãy bỏ chọn **Local** và chọn đúng worker dự định.
4. Dùng `http://localhost:11434` cho Anthropic Messages, hoặc `http://localhost:11434/v1` cho truy cập tương thích OpenAI. Đổi máy chủ khi Ollama chạy ở nơi khác.
5. Để trống khóa cho instance Ollama cục bộ không yêu cầu xác thực. Đặt **Kiểm tra từ** thành máy tính sẽ liên hệ Ollama, rồi lấy danh sách mô hình và lưu. **Kiểm tra từ** chỉ kiểm soát việc kiểm tra và khám phá mô hình. Nó không thay đổi việc gán.

Garcon đọc danh sách mô hình của Ollama từ trình thực thi đã chọn và gắn nhãn mô hình cục bộ là `(local)`. Claude Code và Trò chuyện trực tiếp có thể dùng đường truyền Anthropic; Codex và Trò chuyện trực tiếp có thể dùng đường truyền OpenAI tương thích. Codex yêu cầu hỗ trợ Responses API.

## Chọn và duy trì mô hình {#select-and-maintain-models}

Tạo cuộc trò chuyện trên một trình thực thi được gán và chọn mô hình dưới nhà cung cấp đó. Cuộc trò chuyện không thể chuyển giữa mô hình cục bộ và mô hình đám mây giữa phiên; hãy bắt đầu cuộc trò chuyện mới cho thay đổi đó.

Sau khi tải thêm mô hình, hãy lấy danh sách mô hình lại và lưu danh sách. Với nhiều máy tính có các tập mô hình khác nhau, hãy dùng các hồ sơ riêng. Chia sẻ một hồ sơ nghĩa là chia sẻ cả danh sách mô hình đã lưu lẫn cấu hình endpoint.

## Khắc phục sự cố {#troubleshooting}

- **Kết nối bị từ chối:** hãy chạy lệnh `curl` kiểm tra trên trình thực thi, không chỉ trên máy tính chạy trình duyệt của bạn.
- **Yêu cầu đi đến proxy:** hãy kiểm tra [proxy nhà cung cấp](/vi/providers/#provider-proxies) và thêm máy chủ Ollama vào danh sách bỏ qua proxy.
- **Thiếu mô hình:** hãy xác minh việc gán, làm mới danh sách mô hình đã lưu của nhà cung cấp và chọn đúng giao thức/tích hợp.
- **Chạy được trên máy chủ nhưng không chạy trong Docker:** `localhost` bên trong container là chính container đó. Hãy cấu hình địa chỉ kết nối được và chính sách mạng phù hợp.
- **Lưu lượng đám mây ngoài dự kiến:** suy luận cục bộ không tự động đổi việc tạo tiêu đề, tinh chỉnh prompt hoặc các mô hình chạy một lần đã cấu hình khác. Hãy xem lại những tùy chọn đó trong **Tự động hóa**.

Dùng endpoint cục bộ là lựa chọn định tuyến, không phải lời hứa chung rằng mọi tính năng đã cấu hình đều chạy ngoại tuyến.
