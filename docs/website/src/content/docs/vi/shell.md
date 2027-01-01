---
title: "Cuộc trò chuyện Shell và Notes"
description: "Chạy lệnh shell có ghi lại kết quả hoặc lưu ghi chú văn bản thuần và Markdown trong Garcon, với giới hạn rõ ràng về trạng thái tiến trình và việc dùng mô hình."
---

Shell cung cấp hội thoại lệnh/kết quả mà không cần nhà cung cấp mô hình. Các chế độ Notes dùng cùng kiểu lịch sử để lưu văn bản thuần hoặc Markdown đã được lọc an toàn. Cả hai vẫn thuộc về một trình thực thi và một dự án.

## Chọn chế độ {#select-a-mode}

Tạo cuộc trò chuyện mới, chọn Shell, rồi chọn Sh, Bash, Zsh, Fish, Notes hoặc Notes (Markdown) từ danh mục khả dụng. Các shell lệnh được phát hiện trên `PATH` của trình thực thi. Linux và macOS cung cấp Shell; trình thực thi Windows thì không.

Đổi chế độ yêu cầu cuộc trò chuyện đang rảnh, không có đầu vào người dùng hoặc đầu vào điều khiển trong hàng đợi. Điều này ngăn văn bản được xếp hàng dưới dạng ghi chú biến thành lệnh thực thi được.

## Ngữ nghĩa lệnh {#command-semantics}

Mỗi lần gửi khởi chạy một tiến trình mới. Chỉ thư mục làm việc đã xác nhận của lệnh được chuyển tiếp sang lệnh tiếp theo. Biến, lệnh export, alias, hàm, tùy chọn shell và môi trường đã kích hoạt không tồn tại sang lệnh sau. Hãy đặt các lệnh phụ thuộc vào nhau vào một lần gửi nhiều dòng.

```sh
cd packages/api
export TEST_MODE=focused
bun test
```

Các thay đổi trên hệ thống tệp vẫn tồn tại bình thường. Cấu hình khởi động không phải login chạy ở mỗi lần gọi; thiết lập phụ thuộc terminal có thể hoạt động khác khi qua pipe. Hãy dùng [terminal tương tác](/vi/terminals/) cho các chương trình đòi hỏi TTY.

Stdout và stderr xuất hiện sau khi tiến trình thoát và đã xả xong đầu ra, không phải đầu ra trực tiếp. Thêm tiền tố `/md ` hoặc `/markdown ` trước lệnh để hiển thị stdout dưới dạng Markdown đã lọc an toàn; stderr vẫn hiển thị nguyên văn. Liên kết tương đối tính theo thư mục khởi đầu của lệnh.

## Đầu vào nguyên văn {#literal-input}

Trong các cuộc trò chuyện Shell và Notes đã lưu, Garcon xử lý các thao tác ô soạn này mà không gửi văn bản lệnh đến trình thực thi.

- `/rename TITLE`, `/move top`, `/move bottom`, `/tag add TAGS` và `/tag rm TAGS` tổ chức cuộc trò chuyện.
- `/fork` không kèm đối số sao chép lịch sử giữ lại mà không gửi đầu vào. `/clear` không kèm đối số hỏi xác nhận trước khi xóa lịch sử đang hiển thị.
- `/in 5m pwd` lưu một [đầu vào trì hoãn](/vi/schedules/#delayed-shell-commands-and-notes). Trong Shell, nó để lại một lệnh ở trạng thái chờ có thể chạy không người giám sát. Trong Notes, nó đặt lịch văn bản đó thành ghi chú.

Các thao tác này chạy trên bộ điều khiển và có thể hoạt động khi trình thực thi ngoại tuyến nếu khả năng của nó đã biết. Dùng chữ thường ở đầu dòng đầu tiên, theo sau bằng khoảng trắng ASCII hoặc hết đầu vào. Chỉ khoảng trắng mới được phép theo sau `/fork` hoặc `/clear`. Các dạng như `/fork text` và `/clear argument` đi tiếp nguyên văn.

**Bắt đầu bằng một dấu cách để bỏ qua các thao tác của ô soạn tin nhắn.** Trong Notes, dấu cách vẫn nằm lại trong ghi chú. Trong Shell, shell vẫn diễn giải đầu vào đó thành lệnh. Đầu vào từ CLI, đầu vào khởi tạo tự động, đầu ra in ra và Tải lại không bao giờ kích hoạt những thao tác ô soạn này.

Ô soạn tin nhắn không khám phá lệnh nhà cung cấp hay kỹ năng trong các chế độ này. Garcon giữ nguyên nội dung nhắc tệp và không tự động thêm prompt hay script. Tệp đính kèm bị tắt. Hãy kiểm tra prompt đã chèn và văn bản đã tinh chỉnh trước khi chạy.

## Notes {#notes}

Notes lưu đúng văn bản đã gửi mà không khởi động tiến trình shell, không nạp tệp khởi động và không tạo phản hồi trợ lý. Định dạng được lưu theo từng tin nhắn nên đổi chế độ không định dạng lại các ghi chú trước đó. Sao chép trả về nguyên văn nội dung ban đầu.

Notes không phải sổ tay ngoại tuyến: trình thực thi và dự án vẫn được yêu cầu. Việc tự động tạo tiêu đề có thể gửi ghi chú đầu tiên tới mô hình AI đã cấu hình khi được bật. Hãy xem lại cài đặt **Tự động hóa** nếu bạn muốn ghi chú không bao giờ đi vào yêu cầu tới mô hình.

## Dừng, fork và bàn giao {#stop-fork-and-handoff}

Thao tác Dừng không bảo đảm luôn thành công và không hoàn tác các tác động lên hệ thống tệp. Hãy kiểm tra trạng thái thực tế sau lệnh không chắc chắn. Bản fork Shell sao chép lịch sử và thư mục mà không thực thi các lệnh đã chép. Shell có thể bàn giao cho tác nhân AI; bàn giao vào Shell bị từ chối. `/compact` của nó không cung cấp rút gọn AI gốc.
