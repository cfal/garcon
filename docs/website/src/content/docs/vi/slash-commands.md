---
title: "Tham chiếu lệnh bắt đầu bằng dấu gạch chéo"
description: "Tra cứu các lệnh bắt đầu bằng dấu gạch chéo tích hợp của Garcon cho ngữ cảnh, fork, đặt lịch, đổi tên, sắp xếp, thẻ, định hướng và chèn đoạn mẫu."
---

Lệnh bắt đầu bằng dấu gạch chéo trong ô soạn tin nhắn do Garcon hoặc tích hợp đã chọn xử lý. Chúng khác với các khối [Garcon Script](/vi/garcon-script/) và khác với CLI bên ngoài.

## Tham chiếu lệnh tích hợp {#built-in-reference}

| Lệnh | Tác dụng |
| --- | --- |
| `/clear` | Chỉ trong Shell và Notes: sau khi xác nhận, xóa phần lịch sử đang hiển thị trong sổ bản ghi mà không hoàn tác lệnh đã chạy |
| `/compact [instructions]` | Yêu cầu rút gọn gốc khi được hỗ trợ |
| `/fork` | Fork cuộc trò chuyện bằng khả năng hiện có của tích hợp |
| `/handoff <prompt>` | Tiếp tục trong cuộc trò chuyện mới với ngữ cảnh đã chuẩn bị và rút gọn |
| `/in <duration> <prompt>` | Đặt lịch gửi prompt trong cuộc trò chuyện đã tồn tại này |
| `/rename <title>` | Đổi tên cuộc trò chuyện này |
| `/move top` hoặc `/move bottom` | Đổi vị trí trong mục của nó khi sắp xếp Thủ công |
| `/tag add <tag>...` hoặc `/tag rm <tag>...` | Thêm hoặc gỡ một hay nhiều thẻ cuộc trò chuyện phân cách bằng khoảng trắng |
| `/steer <guidance>` | Dẫn dắt lượt đang chạy khi được hỗ trợ |
| `/st <guidance>` | Tên viết tắt của `/steer` |
| `/snippet <alias> [arguments]` hoặc `/s <alias> [arguments]` | Mở rộng đoạn mẫu đã lưu theo bí danh hoặc thêm tập lệnh theo đúng bí danh |

Menu nhận biết khả năng và chế độ. Nó cũng hiển thị lệnh tác nhân và kỹ năng tìm thấy. Tên tích hợp trùng khớp được ưu tiên hơn mục tìm thấy; việc có mặt trong menu thôi chưa chứng minh mọi runtime đều hỗ trợ thao tác đó.

## Rút gọn và bàn giao {#compaction-and-handoff}

Hãy kiểm tra tích hợp đã chọn có hỗ trợ rút gọn gốc không. Nếu không, hãy dùng bàn giao để tiếp tục với ít ngữ cảnh hơn.

Dùng bàn giao để chuẩn bị bước tiếp nối có giới hạn khi đổi phiên. Cả rút gọn lẫn bàn giao đều không sao chép tệp dự án. Đổi trình thực thi từ ô soạn tin nhắn dùng quy trình chọn đích trong [bàn giao](/vi/executors/handoffs/).

## Thời gian và đầu vào nguyên văn {#timing-and-literal-input}

`/in` nhận các đơn vị `d`, `h` và `m` theo đúng thứ tự, từ một phút đến 365 ngày, và yêu cầu cuộc trò chuyện đã tồn tại. Trình soạn prompt theo lịch xử lý việc lặp lại cùng các nút tạm dừng/tiếp tục.

Trong các cuộc trò chuyện Shell và Notes đã lưu, ô soạn tin nhắn nhận diện `/rename <title>`, `/move top|bottom`, `/tag add|rm <tags>`, `/in <duration> <text>`, `/fork` không kèm nội dung và `/clear` đã xác nhận. Phải bắt đầu ở cột số không và viết thường. Phân tách tên lệnh và đối số bằng khoảng trắng ASCII. Chỉ khoảng trắng ở cuối mới được phép sau `/fork` và `/clear`.

Khoảng trắng ở đầu sẽ bỏ qua các thao tác của ô soạn tin nhắn. Các dạng khác như `/fork text`, `/compact` và `/steer` đi tiếp thành đầu vào. Shell xử lý `/md ` và `/markdown ` như tiền tố định dạng stdout. Xem [đầu vào Shell](/vi/shell/#literal-input).

**`/in` lưu một đầu vào dùng một lần có thể chạy không người giám sát.** Trong mọi chế độ cuộc trò chuyện, nó bỏ qua lần chạy nếu cuộc trò chuyện đang bận, có đầu vào đang chờ hoặc hàng đợi đang tạm dừng. Hãy xem [lệnh và ghi chú trì hoãn](/vi/schedules/#delayed-shell-commands-and-notes) trước khi đặt lịch.

Để hiểu rõ khác biệt giữa hàng đợi, định hướng và dừng, xem [điều khiển lượt đang chạy](/vi/queues-and-steering/).
