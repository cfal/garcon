---
title: "Terminal"
description: "Mở terminal tương tác trên trình thực thi Local hoặc từ xa và hiểu thông tin xác thực shell, thư mục làm việc và vòng đời của terminal."
---

Terminal là shell tương tác trên một trình thực thi. Hãy dùng chúng để chạy kiểm thử, build, luồng đăng nhập và các lệnh cần terminal thật thay vì một lần gửi cuộc trò chuyện Shell.

## Mở terminal {#open-a-terminal}

Mở Terminal từ menu thêm của cửa sổ không gian làm việc hoặc bộ khởi chạy terminal. Chọn máy và xác nhận nhãn đích trước khi gõ phím. Terminal từ xa chạy với quyền của tài khoản worker và các công cụ đã cài trên máy đó.

Trên điện thoại, chọn **Mở terminal** trong menu cuộc trò chuyện. Nó quay về terminal đang chạy trên trình thực thi của cuộc trò chuyện, hoặc bắt đầu một terminal ở đó trong thư mục của cuộc trò chuyện. Để bắt đầu terminal trên máy khác, hãy dùng **+** trên thanh công cụ terminal.

Đặt terminal cạnh cuộc trò chuyện hoặc chế độ xem Git. Dùng nhiều terminal cho các tác vụ chạy lâu tách biệt, đồng thời giữ nhãn máy tính và thư mục của chúng hiển thị rõ. Phiên terminal không phải lượt tác nhân lập trình và không dùng mô hình của nhà cung cấp API.

## Cấu hình và thông tin xác thực {#configuration-and-credentials}

Trên máy Unix, trình thực thi chạy terminal dùng `GARCON_TERMINAL_SHELL`, nếu không có thì lùi về `SHELL` rồi đến `/bin/bash`. Đặt biến trong môi trường bộ điều khiển cho Local được quản lý và đặt riêng trong môi trường của từng worker từ xa. Trình thực thi Windows dùng `powershell.exe`.

Terminal trong Docker thấy hệ thống tệp và bộ công cụ của container; hãy cài runtime ngôn ngữ còn thiếu vào image thay vì mặc định rằng công cụ trên máy chủ khả dụng.

Đăng nhập nhà cung cấp và Git thực hiện trong terminal thuộc về tài khoản thực thi đó. Đừng dán thông tin xác thực kết nối bộ điều khiển vào lệnh hay bản ghi hội thoại mà tác nhân có thể thấy. Quyền truy cập CLI ở phía worker đòi hỏi [quyền CLI của trình thực thi](/vi/permissions/#keep-boundaries-explicit) riêng biệt.

## Vòng đời {#lifecycle}

Đóng chế độ xem, ngắt kết nối trình duyệt, đăng xuất, dừng tác nhân và kết thúc tiến trình terminal là những thao tác khác nhau. Mất xác thực trình duyệt sẽ gỡ các đăng ký nhận luồng; nó không hứa dừng công việc đã được tiếp nhận hay tiến trình shell.

Terminal từ xa có thể tiếp tục hoạt động sau khi bộ điều khiển khởi động lại nếu worker vẫn chạy. Worker khởi động lại sẽ mất các PTY đang hoạt động của nó. Đừng dùng lịch sử cuộn của terminal làm bản ghi duy nhất của một tác vụ quan trọng; hãy lưu nhật ký ở nơi tác vụ chạy và kiểm tra trạng thái tiến trình sau khi kết nối lại.

## Cuộc trò chuyện Shell hay terminal? {#shell-chat-or-terminal}

Chọn terminal cho công cụ tương tác, biến shell tồn tại giữa các lệnh và đầu ra trực tiếp. Chọn [cuộc trò chuyện Shell](/vi/shell/) cho các lượt lệnh/kết quả được ghi lại, tiến trình mới cho từng lệnh và ghi chú văn bản thuần hoặc Markdown. Cuộc trò chuyện Shell chỉ giữ thư mục làm việc đã xác nhận, không giữ môi trường shell tương tác đầy đủ.
